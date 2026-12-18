// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal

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

use crate::config::PortaConfigState;
use crate::is_shutting_down;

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

static HTTP_JOBS: Lazy<Mutex<HashMap<String, HttpControl>>> = Lazy::new(|| Mutex::new(HashMap::new()));

#[tauri::command]
pub fn ipc_http_pause(job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.paused.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

#[tauri::command]
pub fn ipc_http_resume(job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.paused.store(false, Ordering::SeqCst);
        return true;
    }
    false
}

#[tauri::command]
pub fn ipc_http_cancel(job_id: String) -> bool {
    if let Some(ctrl) = HTTP_JOBS.lock().get(&job_id) {
        ctrl.cancelled.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

#[tauri::command]
pub async fn ipc_http_download(
    app: AppHandle,
    req: HttpDownloadRequest,
) -> Result<HttpDownloadResult, String> {
    let cfg = app.state::<PortaConfigState>();
    let root = cfg.root.clone();
    let dl_dir = root.join("data").join("downloads");
    let tmp_dir = root.join("data").join("tmp");
    fs::create_dir_all(&dl_dir).map_err(|e| format!("cannot create downloads dir: {e}"))?;
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("cannot create tmp dir: {e}"))?;

    let safe_name = sanitize_filename(&req.output_filename);
    let job_id = req.job_id.clone().unwrap_or_else(|| format!("http-{}", chrono_like_id()));

    let (default_chunks, default_limit) = {
        let g = cfg.cfg.lock().unwrap();
        (g.engine.http_chunks_per_file, g.engine.speed_limit_kbps)
    };
    let chunks = req.chunks.unwrap_or(default_chunks).clamp(1, 32);
    let speed_limit = req.speed_limit_kbps.unwrap_or(default_limit);

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTP client setup failed: {e}"))?;

    // Probe is best-effort: a HEAD failure or a server that omits Content-Length
    // falls back to a single streaming GET instead of aborting the job.
    let probe = match probe_total_size(&client, &req.url).await {
        Ok(p) => p,
        Err(e) => {
            emit_progress(&app, &job_id, 0, 0, 0, "error", Some(e.clone()));
            return Err(e);
        }
    };
    let total = probe.bytes;
    let supports_ranges = probe.range_supported && total > 0;

    // Unique per-run staging directory: stale .part files from an earlier job
    // with the same output filename must never be counted or joined.
    let part_dir = tmp_dir.join(format!(
        "{}.{}.parts",
        sanitize_filename(&format!("{}-{}", safe_name, job_id)),
        chrono_like_id()
    ));
    fs::create_dir_all(&part_dir).map_err(|e| format!("cannot create part dir: {e}"))?;

    let paused = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    HTTP_JOBS.lock().insert(
        job_id.clone(),
        HttpControl {
            paused: paused.clone(),
            cancelled: cancelled.clone(),
        },
    );

    emit_progress(&app, &job_id, 0, total, 0, "running", None);

    // Never let chunk_count exceed the byte count: total/chunk_count would be 0
    // and every chunk would underflow its end_byte (blanket download bug).
    let chunk_count = if supports_ranges {
        let max_useful = total.min(32) as u32;
        chunks.min(max_useful.max(1))
    } else {
        1
    };
    let chunk_size = if supports_ranges && chunk_count > 0 {
        ((total as u128 + chunk_count as u128 - 1) / chunk_count as u128) as u64
    } else {
        0
    };
    let per_chunk_kbps = if speed_limit > 0 && chunk_count > 1 {
        (speed_limit / chunk_count as u64).max(1)
    } else {
        speed_limit
    };

    let downloaded = Arc::new(AtomicU64::new(0));
    let start = Instant::now();
    let mut handles = Vec::new();

    for i in 0..chunk_count {
        let start_byte = if supports_ranges {
            (i as u64).saturating_mul(chunk_size)
        } else {
            0
        };
        let end_byte = if supports_ranges {
            let candidate_end = start_byte.saturating_add(chunk_size);
            let clamped_end = candidate_end.min(total);
            if clamped_end == 0 || start_byte >= total {
                continue;
            }
            clamped_end.saturating_sub(1)
        } else {
            0
        };
        let part_path = part_dir.join(format!("part_{:03}", i));

        let client = client.clone();
        let url = req.url.clone();
        let downloaded_c = downloaded.clone();
        let app_c = app.clone();
        let job_id_c = job_id.clone();
        let paused_c = paused.clone();
        let cancelled_c = cancelled.clone();

        handles.push(tokio::spawn(async move {
            download_chunk(
                client,
                url,
                part_path,
                start_byte,
                end_byte,
                supports_ranges,
                downloaded_c,
                app_c,
                job_id_c,
                total,
                start,
                paused_c,
                cancelled_c,
                per_chunk_kbps,
            )
            .await
        }));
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
                    run_err = Some(format!("task join failed: {e}"));
                }
            }
        }
    }

    if let Some(err) = run_err {
        HTTP_JOBS.lock().remove(&job_id);
        let _ = fs::remove_dir_all(&part_dir);
        let state = if cancelled.load(Ordering::SeqCst) { "cancelled" } else { "error" };
        emit_progress(
            &app,
            &job_id,
            downloaded.load(Ordering::SeqCst),
            total,
            0,
            state,
            Some(err.clone()),
        );
        return Err(err);
    }

    // Pick a collision-free destination only once all chunks are complete.
    let out_path = unique_output_path(&dl_dir, &safe_name);
    if let Err(e) = join_parts(&part_dir, &out_path, chunk_count) {
        HTTP_JOBS.lock().remove(&job_id);
        let _ = fs::remove_dir_all(&part_dir);
        let state = if cancelled.load(Ordering::SeqCst) { "cancelled" } else { "error" };
        emit_progress(
            &app,
            &job_id,
            downloaded.load(Ordering::SeqCst),
            total,
            0,
            state,
            Some(e.clone()),
        );
        return Err(e);
    }
    let _ = fs::remove_dir_all(&part_dir);
    HTTP_JOBS.lock().remove(&job_id);

    let sha = match sha256_of_file(&out_path) {
        Ok(s) => s,
        Err(e) => {
            emit_progress(&app, &job_id, 0, total, 0, "error", Some(e.clone()));
            return Err(e);
        }
    };
    let verified = match &req.expected_sha256 {
        Some(expected) => expected.eq_ignore_ascii_case(&sha),
        None => true,
    };

    let bytes = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    emit_progress(&app, &job_id, bytes, bytes, 0, "completed", None);

    Ok(HttpDownloadResult {
        job_id,
        path: out_path.to_string_lossy().to_string(),
        sha256: sha,
        bytes,
        verified,
    })
}

#[tauri::command]
pub fn ipc_http_verify(path: String, expected_sha256: String) -> Result<bool, String> {
    let actual = sha256_of_file(Path::new(&path))?;
    Ok(actual.eq_ignore_ascii_case(&expected_sha256))
}

struct ProbeResult {
    bytes: u64,
    range_supported: bool,
}

async fn probe_total_size(client: &reqwest::Client, url: &str) -> Result<ProbeResult, String> {
    if let Ok(resp) = client.head(url).send().await {
        if resp.status().is_success() {
            let bytes = resp.content_length().unwrap_or(0);
            let range_supported = resp
                .headers()
                .get("accept-ranges")
                .map(|v| v.to_str().unwrap_or("").eq_ignore_ascii_case("bytes"))
                .unwrap_or(false);
            if bytes > 0 {
                return Ok(ProbeResult { bytes, range_supported });
            }
        }
    }

    // HEAD unavailable or missing Content-Length: issue a one-byte ranged GET
    // and read Content-Range / Content-Length without downloading the body.
    let resp = client
        .get(url)
        .header("Range", "bytes=0-0")
        .send()
        .await
        .map_err(|e| format!("probe request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status));
    }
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
    Ok(ProbeResult { bytes, range_supported })
}

#[allow(clippy::too_many_arguments)]
async fn download_chunk(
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
    speed_limit_kbps: u64,
) -> Result<(), String> {
    let chunk_len = if supports_ranges && end_byte >= start_byte {
        end_byte - start_byte + 1
    } else {
        0
    };
    let mut existing = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    if supports_ranges && existing > chunk_len {
        existing = 0;
    }
    let mut counted_existing = 0u64;
    if supports_ranges && existing > 0 {
        if existing == chunk_len {
            downloaded.fetch_add(existing, Ordering::SeqCst);
            return Ok(());
        }
        downloaded.fetch_add(existing, Ordering::SeqCst);
        counted_existing = existing;
    }
    let resume_from = if supports_ranges {
        start_byte.saturating_add(existing)
    } else {
        start_byte
    };
    if supports_ranges && resume_from > end_byte {
        return Ok(());
    }

    let mut req = client.get(&url);
    if supports_ranges && end_byte >= start_byte {
        req = req.header("Range", format!("bytes={}-{}", resume_from, end_byte));
    }
    let mut response = req.send().await.map_err(|e| format!("request failed: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status));
    }

    let mut reset_file = (!supports_ranges && existing > 0) || counted_existing > 0;
    if supports_ranges && status.as_u16() == 200 {
        // Server ignored Range. Writing the full body into a chunk part would
        // duplicate the whole file once per chunk, so only allow it for a
        // single full-file chunk and restart that one cleanly.
        let single_full = start_byte == 0 && total > 0 && end_byte == total.saturating_sub(1);
        if !single_full {
            return Err(
                "server ignored Range request (HTTP 200); aborting to avoid duplicate chunks".into(),
            );
        }
        reset_file = true;
        if counted_existing > 0 {
            downloaded.fetch_sub(counted_existing, Ordering::SeqCst);
        }
    } else if supports_ranges && status.as_u16() != 206 {
        // Some proxies return 200/203/299 but only 206 carries the requested
        // byte window. Treat any non-206 as a protocol mismatch.
        return Err(format!(
            "unexpected HTTP {} for ranged request (expected 206)",
            status
        ));
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!reset_file)
        .truncate(reset_file)
        .open(&part_path)
        .map_err(|e| format!("cannot open chunk part: {e}"))?;

    let mut last_emit = Instant::now();
    let mut token_bucket: u64 = 0;

    loop {
        if is_shutting_down() || cancelled.load(Ordering::SeqCst) {
            let _ = file.sync_all();
            return Err("cancelled".into());
        }
        if paused.load(Ordering::SeqCst) {
            emit_progress(&app, &job_id, downloaded.load(Ordering::SeqCst), total, 0, "paused", None);
            while paused.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if is_shutting_down() || cancelled.load(Ordering::SeqCst) {
                    let _ = file.sync_all();
                    return Err("cancelled".into());
                }
            }
            emit_progress(&app, &job_id, downloaded.load(Ordering::SeqCst), total, 0, "running", None);
        }

        // reqwest 0.12's Response no longer implements AsyncRead; `chunk()` is
        // the streaming primitive (available with the `stream` feature).
        let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("stream read failed: {e}"))?
        else {
            break;
        };
        if chunk.is_empty() {
            continue;
        }
        file.write_all(&chunk)
            .map_err(|e| format!("chunk part write failed: {e}"))?;
        let done = downloaded.fetch_add(chunk.len() as u64, Ordering::SeqCst) + chunk.len() as u64;

        if speed_limit_kbps > 0 {
            token_bucket = token_bucket.saturating_add(chunk.len() as u64);
            let budget = speed_limit_kbps.saturating_mul(1024).max(1);
            if token_bucket > budget {
                let over = token_bucket - budget;
                let sleep_ms = ((over as u128 * 1000) / budget as u128).max(1) as u64;
                tokio::time::sleep(Duration::from_millis(sleep_ms.min(5_000))).await;
                token_bucket = 0;
            }
        }

        if last_emit.elapsed() > Duration::from_millis(200) {
            last_emit = Instant::now();
            let elapsed = start_time.elapsed().as_secs_f64().max(0.001);
            let bps = (done as f64 / elapsed) as u64;
            emit_progress(&app, &job_id, done, total, bps, "running", None);
        }
    }

    file.sync_all()
        .map_err(|e| format!("chunk part sync failed: {e}"))?;
    Ok(())
}

fn join_parts(part_dir: &Path, final_path: &Path, chunk_count: u32) -> Result<(), String> {
    let file_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid output filename".to_string())?;
    let tmp_join = final_path.with_file_name(format!(".{file_name}.joining"));
    let _ = fs::remove_file(&tmp_join);

    let result: Result<(), String> = (|| {
        let mut out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_join)
            .map_err(|e| format!("cannot create output file: {e}"))?;
        let mut buf = vec![0u8; 128 * 1024];
        for i in 0..chunk_count {
            let part = part_dir.join(format!("part_{:03}", i));
            let meta = fs::metadata(&part)
                .map_err(|e| format!("missing chunk part {}: {e}", i))?;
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
    })();

    if let Err(e) = result {
        let _ = fs::remove_file(&tmp_join);
        return Err(e);
    }
    fs::rename(&tmp_join, final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_join);
        format!("failed to finalize output file: {e}")
    })
}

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

fn sanitize_filename(name: &str) -> String {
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

fn emit_progress(app: &AppHandle, job_id: &str, done: u64, total: u64, bps: u64, state: &str, message: Option<String>) {
    let percent = if total > 0 { (done as f64 / total as f64) * 100.0 } else { 0.0 };
    let _ = app.emit(
        "http://progress",
        HttpDownloadProgress {
            job_id: job_id.to_string(),
            downloaded_bytes: done,
            total_bytes: total,
            bytes_per_sec: bps,
            percent,
            state: state.to_string(),
            message,
        },
    );
}

fn chrono_like_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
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
}
