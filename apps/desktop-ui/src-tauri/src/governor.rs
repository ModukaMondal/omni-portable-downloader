// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// governor.rs - download engine scheduler.
//
//   * concurrency gate    - at most `engine.max_concurrent_jobs` active jobs
//   * priority lanes      - high runs before normal before low while waiting
//   * global + per-task   - shared token buckets so the configured speed
//     speed limits          limit is a ceiling across ALL jobs, not per job
//   * retry backoff       - exponential with deterministic jitter per job id
//   * HTTP error taxonomy - 401/403/404/410 are EXPIRED_LINK, 429/5xx retry
//   * duplicate detector  - normalized-URL and expected-hash matches

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::config::PortaConfigState;
use crate::integrity::magnet_matches;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    High,
    Normal,
    Low,
}

impl Priority {
    pub fn parse(raw: &str) -> Priority {
        match raw.trim().to_ascii_lowercase().as_str() {
            "high" | "urgent" => Priority::High,
            "low" | "background" => Priority::Low,
            _ => Priority::Normal,
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Priority::High => 0,
            Priority::Normal => 1,
            Priority::Low => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Priority::High => "high",
            Priority::Normal => "normal",
            Priority::Low => "low",
        }
    }
}

// ---------------------------------------------------------------------------
// Retry math
// ---------------------------------------------------------------------------

pub const RETRY_BASE_MS: u64 = 500;
pub const RETRY_MAX_MS: u64 = 30_000;

/// Exponential backoff for the n-th failed attempt (attempt is 1-based).
/// Deterministic jitter (0..250 ms) derived from the job id keeps a fleet of
/// retries from hammering the origin in lockstep without needing rand.
pub fn backoff_delay_ms(attempt: u32, job_id: &str) -> u64 {
    let exp = attempt.saturating_sub(1).min(16);
    let base = RETRY_BASE_MS.saturating_mul(1u64 << exp).min(RETRY_MAX_MS);
    let mut h: u64 = 1469598103934665603;
    for b in job_id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    let jitter = h % 251;
    (base + jitter).min(RETRY_MAX_MS + 250)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorClass {
    pub code: String,
    pub retryable: bool,
}

/// Map an HTTP status to the stable UI error code.
pub fn classify_http_status(status: u16) -> Option<ErrorClass> {
    let (code, retryable) = match status {
        401 | 403 | 404 | 410 => ("EXPIRED_LINK", false),
        408 => ("REQUEST_TIMEOUT", true),
        429 => ("RATE_LIMITED", true),
        500..=599 => ("SERVER_ERROR", true),
        _ => return None,
    };
    Some(ErrorClass {
        code: code.into(),
        retryable,
    })
}

/// Errors from the transport layer (DNS, reset, timeout) are retryable;
/// TLS certificate failures and protocol mismatches are not.
pub fn classify_transport_error(message: &str) -> ErrorClass {
    let lower = message.to_ascii_lowercase();
    if lower.contains("certificate") || lower.contains("tls") || lower.contains("invalid url") {
        return ErrorClass {
            code: "NETWORK_FATAL".into(),
            retryable: false,
        };
    }
    if lower.contains("ignored range") || lower.contains("unexpected http") {
        return ErrorClass {
            code: "RANGE_MISMATCH".into(),
            retryable: false,
        };
    }
    ErrorClass {
        code: "NETWORK".into(),
        retryable: true,
    }
}

// ---------------------------------------------------------------------------
// Duplicate detection
// ---------------------------------------------------------------------------

/// Lowercase scheme + host, strip fragment, keep path/query order intact.
pub fn normalize_dup_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    if let Some(pos) = without_frag.find("://") {
        let (scheme, rest) = without_frag.split_at(pos);
        let rest = &rest[3..];
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let authority = authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .to_ascii_lowercase();
        let mut url = format!("{}://{}{}", scheme.to_ascii_lowercase(), authority, path);
        while url.ends_with('/') && !url.ends_with("://") {
            url.pop();
        }
        url
    } else {
        without_frag.trim_end_matches('/').to_ascii_lowercase()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateMatch {
    pub job_id: Option<String>,
    pub reason: String,
}

/// Existing queue entries as `(job_id, url, expected_sha256)`.
pub fn find_duplicate(
    url: &str,
    expected_sha256: Option<&str>,
    existing: &[(String, String, Option<String>)],
    ignore_job_id: Option<&str>,
) -> Option<DuplicateMatch> {
    let norm = normalize_dup_url(url);
    let wanted_sha = expected_sha256
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    for (id, other_url, other_sha) in existing {
        if ignore_job_id == Some(id.as_str()) {
            continue;
        }
        if normalize_dup_url(other_url) == norm {
            return Some(DuplicateMatch {
                job_id: Some(id.clone()),
                reason: "same normalized URL already queued".into(),
            });
        }
        // Two magnet links with different query order/trackers are the same
        // torrent when their decoded info-hash matches (hex or base32 forms).
        if url.trim().to_ascii_lowercase().starts_with("magnet:")
            && other_url.trim().to_ascii_lowercase().starts_with("magnet:")
            && magnet_matches(url, other_url)
        {
            return Some(DuplicateMatch {
                job_id: Some(id.clone()),
                reason: "same magnet info-hash already queued".into(),
            });
        }
        if let (Some(a), Some(b)) = (&wanted_sha, other_sha) {
            if !a.is_empty() && a.eq_ignore_ascii_case(b.trim()) {
                return Some(DuplicateMatch {
                    job_id: Some(id.clone()),
                    reason: "same expected SHA-256 already queued".into(),
                });
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Speed limiter (shared buckets)
// ---------------------------------------------------------------------------

/// Pure token-bucket step. `allowance` may go negative; the caller sleeps for
/// the returned delay and the bucket restarts at zero.
pub fn throttle_step(elapsed_secs: f64, allowance: f64, rate_bytes_per_sec: f64, bytes: u64) -> (f64, f64) {
    if rate_bytes_per_sec <= 0.0 {
        return (0.0, 0.0);
    }
    let refilled = (allowance + elapsed_secs.max(0.0) * rate_bytes_per_sec).min(rate_bytes_per_sec);
    let after = refilled - bytes as f64;
    if after >= 0.0 {
        (0.0, after)
    } else {
        let delay = (-after / rate_bytes_per_sec).min(5.0);
        (delay, 0.0)
    }
}

struct Bucket {
    allowance: f64,
    updated: Instant,
}

// ---------------------------------------------------------------------------
// Governor state
// ---------------------------------------------------------------------------

struct Waiter {
    job_id: String,
    priority: u8,
    seq: u64,
}

struct GovInner {
    running: HashSet<String>,
    waiters: Vec<Waiter>,
    seq: u64,
}

pub struct EngineGovernor {
    inner: Mutex<GovInner>,
    buckets: Mutex<HashMap<String, Bucket>>,
    notify: tokio::sync::Notify,
}

pub struct GovPermit {
    gov: Arc<EngineGovernor>,
    pub job_id: String,
    released: bool,
}

impl Drop for GovPermit {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut inner = self.gov.inner.lock();
        inner.running.remove(&self.job_id);
        inner.waiters.retain(|w| w.job_id != self.job_id);
        drop(inner);
        self.gov.notify.notify_waiters();
    }
}

impl EngineGovernor {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(GovInner {
                running: HashSet::new(),
                waiters: Vec::new(),
                seq: 0,
            }),
            buckets: Mutex::new(HashMap::new()),
            notify: tokio::sync::Notify::new(),
        }
    }

    /// Wait for a concurrency slot. Respects priority lanes: a high-priority
    /// waiter is admitted before any queued normal/low waiter. Returns None if
    /// `cancelled` flips while waiting.
    pub async fn acquire(
        self: &Arc<Self>,
        job_id: &str,
        priority: Priority,
        limit: usize,
        cancelled: Arc<AtomicBool>,
    ) -> Option<GovPermit> {
        let limit = limit.max(1);
        let rank = priority.rank();
        loop {
            if cancelled.load(Ordering::SeqCst) {
                return None;
            }
            {
                let mut inner = self.inner.lock();
                let already_running = inner.running.contains(job_id);
                if already_running {
                    return Some(GovPermit {
                        gov: self.clone(),
                        job_id: job_id.to_string(),
                        released: false,
                    });
                }
                // Ensure we are registered as a waiter so priority ordering is stable.
                let my_seq = if let Some(w) = inner.waiters.iter_mut().find(|w| w.job_id == job_id) {
                    w.priority = rank;
                    w.seq
                } else {
                    inner.seq += 1;
                    let seq = inner.seq;
                    inner.waiters.push(Waiter {
                        job_id: job_id.to_string(),
                        priority: rank,
                        seq,
                    });
                    seq
                };
                let has_better_waiter = inner
                    .waiters
                    .iter()
                    .any(|w| w.job_id != job_id && (w.priority < rank || (w.priority == rank && w.seq < my_seq)));
                if inner.running.len() < limit && !has_better_waiter {
                    inner.running.insert(job_id.to_string());
                    inner.waiters.retain(|w| w.job_id != job_id);
                    return Some(GovPermit {
                        gov: self.clone(),
                        job_id: job_id.to_string(),
                        released: false,
                    });
                }
            }
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(150)) => {}
            }
        }
    }

    /// Consume `bytes` from the named bucket capped at `limit_kbps` (0 = off).
    pub async fn throttle(&self, key: &str, bytes: u64, limit_kbps: u64) {
        if limit_kbps == 0 || bytes == 0 {
            return;
        }
        let rate = limit_kbps as f64 * 1024.0;
        let delay = {
            let mut buckets = self.buckets.lock();
            let now = Instant::now();
            let entry = buckets.entry(key.to_string()).or_insert_with(|| Bucket {
                allowance: rate,
                updated: now,
            });
            let elapsed = now.duration_since(entry.updated).as_secs_f64();
            let (delay, allowance) = throttle_step(elapsed, entry.allowance, rate, bytes);
            entry.allowance = allowance;
            entry.updated = now;
            delay
        };
        if delay > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(delay)).await;
        }
    }

    pub fn running_jobs(&self) -> Vec<String> {
        let mut v: Vec<String> = self.inner.lock().running.iter().cloned().collect();
        v.sort();
        v
    }

    pub fn pending_jobs(&self) -> Vec<String> {
        let inner = self.inner.lock();
        let mut ws: Vec<&Waiter> = inner.waiters.iter().collect();
        ws.sort_by_key(|w| (w.priority, w.seq));
        ws.into_iter().map(|w| w.job_id.clone()).collect()
    }

    pub fn drop_buckets(&self, job_id: &str) {
        let mut buckets = self.buckets.lock();
        buckets.remove(job_id);
    }
}

impl Default for EngineGovernor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub running: Vec<String>,
    pub pending: Vec<String>,
    pub max_concurrent_jobs: u32,
    pub global_speed_limit_kbps: u64,
    pub http_chunks_per_file: u32,
    pub torrent_enable_dht: bool,
}

#[tauri::command]
pub fn ipc_engine_status(
    gov: State<'_, Arc<EngineGovernor>>,
    cfg: State<'_, PortaConfigState>,
) -> EngineStatus {
    let g = cfg.cfg.lock().unwrap();
    EngineStatus {
        running: gov.running_jobs(),
        pending: gov.pending_jobs(),
        max_concurrent_jobs: g.engine.max_concurrent_jobs,
        global_speed_limit_kbps: g.engine.speed_limit_kbps,
        http_chunks_per_file: g.engine.http_chunks_per_file,
        torrent_enable_dht: g.engine.torrent_enable_dht,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_parsing_and_ordering() {
        assert_eq!(Priority::parse("HIGH"), Priority::High);
        assert_eq!(Priority::parse("low"), Priority::Low);
        assert_eq!(Priority::parse("whatever"), Priority::Normal);
        assert!(Priority::High.rank() < Priority::Normal.rank());
        assert!(Priority::Normal.rank() < Priority::Low.rank());
    }

    #[test]
    fn backoff_is_exponential_capped_and_jittered() {
        let a1 = backoff_delay_ms(1, "job-a");
        let a2 = backoff_delay_ms(2, "job-a");
        let a3 = backoff_delay_ms(3, "job-a");
        assert!(a1 < a2 && a2 < a3);
        assert!(a1 >= RETRY_BASE_MS && a1 <= RETRY_BASE_MS + 250);
        assert!(backoff_delay_ms(40, "job-a") <= RETRY_MAX_MS + 250);
        // deterministic for same inputs, differs across job ids
        assert_eq!(a1, backoff_delay_ms(1, "job-a"));
    }

    #[test]
    fn http_status_taxonomy() {
        for s in [401u16, 403, 404, 410] {
            let c = classify_http_status(s).unwrap();
            assert_eq!(c.code, "EXPIRED_LINK");
            assert!(!c.retryable);
        }
        assert_eq!(classify_http_status(429).unwrap().code, "RATE_LIMITED");
        assert!(classify_http_status(503).unwrap().retryable);
        assert_eq!(classify_http_status(200), None);
        assert!(classify_transport_error("certificate verify failed").code == "NETWORK_FATAL");
        assert!(classify_transport_error("connection reset by peer").retryable);
    }

    #[test]
    fn duplicate_detection_by_url_and_hash() {
        let existing = vec![
            ("j1".to_string(), "HTTPS://Example.com/file.zip?x=1#frag".to_string(), None),
            ("j2".to_string(), "https://other.example/b.bin".to_string(), Some("ABCDEF".into())),
        ];
        let m = find_duplicate("https://example.com/file.zip?x=1", Some("zz"), &existing, None).unwrap();
        assert_eq!(m.job_id.as_deref(), Some("j1"));
        let m2 = find_duplicate("https://new.example/c.bin", Some("abcdef"), &existing, None).unwrap();
        assert_eq!(m2.job_id.as_deref(), Some("j2"));
        assert!(find_duplicate("https://example.com/file.zip?x=1", None, &existing, Some("j1")).is_none());
        assert_eq!(normalize_dup_url("https://EXAMPLE.com/a/"), "https://example.com/a");
        assert!(find_duplicate("https://brand.new/x", None, &existing, None).is_none());
    }

    #[test]
    fn throttle_bucket_math() {
        let rate = 1024.0 * 100.0; // 100 KiB/s
        let (delay, allow) = throttle_step(0.0, rate, rate, 1024);
        assert_eq!(delay, 0.0);
        assert!(allow < rate);
        // Drain the full bucket: delay is ~1 second for another full bucket.
        let (delay2, _) = throttle_step(0.0, 0.0, rate, (rate as u64) - 1024);
        assert!(delay2 > 0.5 && delay2 <= 1.0);
        // zero limit disables throttling
        let (d3, _) = throttle_step(0.0, 0.0, 0.0, 9999);
        assert_eq!(d3, 0.0);
    }

    #[tokio::test]
    async fn governor_respects_limit_and_releases() {
        let gov = Arc::new(EngineGovernor::new());
        let c1 = Arc::new(AtomicBool::new(false));
        let p1 = gov.acquire("a", Priority::Normal, 1, c1.clone()).await.unwrap();
        let gov2 = gov.clone();
        let c2 = Arc::new(AtomicBool::new(false));
        let c2b = c2.clone();
        let h = tokio::spawn(async move {
            let permit = gov2.acquire("b", Priority::High, 1, c2b).await;
            permit.is_some()
        });
        // b must still be waiting while a holds the only slot
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!h.is_finished());
        drop(p1);
        let got = tokio::time::timeout(Duration::from_secs(2), h).await.unwrap().unwrap();
        assert!(got);
        assert!(gov.running_jobs().is_empty());
    }

    #[tokio::test]
    async fn governor_cancel_while_waiting() {
        let gov = Arc::new(EngineGovernor::new());
        let c1 = Arc::new(AtomicBool::new(false));
        let _p1 = gov.acquire("a", Priority::Normal, 1, c1).await.unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let gov2 = gov.clone();
        let cancel2 = cancel.clone();
        let h = tokio::spawn(async move { gov2.acquire("b", Priority::Normal, 1, cancel2).await.is_none() });
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel.store(true, Ordering::SeqCst);
        let cancelled = tokio::time::timeout(Duration::from_secs(2), h).await.unwrap().unwrap();
        assert!(cancelled);
    }
}
