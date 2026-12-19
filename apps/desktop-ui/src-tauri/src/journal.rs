// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// journal.rs - crash-safe per-job task journal under ./data/journal/.
//
// Every download route (HTTP chunked, media extractor, torrent) writes one
// JSON document per job after each meaningful state change. Writes go through
// a temp file + rename so a power cut can never leave a half-written journal.
// On restart the UI + backend read these entries to restore paused/queued jobs
// and resume from the recorded byte offsets instead of starting over.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::atomic_write_json;
use crate::paths::sanitize_component;

pub const JOURNAL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobJournal {
    #[serde(default = "journal_version")]
    pub journal_version: u32,
    pub job_id: String,
    /// "http" | "media" | "torrent"
    pub kind: String,
    pub url: String,
    pub output_filename: String,
    #[serde(default)]
    pub output_path: Option<String>,
    /// queued | running | paused | retrying | completed | error | cancelled
    pub state: String,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub verified: Option<bool>,
    #[serde(default)]
    pub priority: String,
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    #[serde(default)]
    pub chunks: Option<u32>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub range_supported: bool,
    #[serde(default)]
    pub chunk_count: u32,
    #[serde(default)]
    pub chunk_size: u64,
    /// Staging directory (relative to the portable root when possible).
    #[serde(default)]
    pub staging_dir: Option<String>,
    /// "same_mount" | "cross_mount"
    #[serde(default)]
    pub staging_mode: Option<String>,
    #[serde(default)]
    pub part_sizes: Vec<u64>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub quarantined_path: Option<String>,
    #[serde(default)]
    pub metadata: Value,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

fn journal_version() -> u32 {
    JOURNAL_VERSION
}

impl JobJournal {
    pub fn new(job_id: &str, kind: &str, url: &str, output_filename: &str) -> Self {
        let now = unix_now();
        Self {
            journal_version: JOURNAL_VERSION,
            job_id: job_id.to_string(),
            kind: kind.to_string(),
            url: url.to_string(),
            output_filename: output_filename.to_string(),
            output_path: None,
            state: "queued".into(),
            downloaded_bytes: 0,
            total_bytes: 0,
            sha256: None,
            verified: None,
            priority: "normal".into(),
            speed_limit_kbps: None,
            chunks: None,
            expected_sha256: None,
            etag: None,
            last_modified: None,
            range_supported: false,
            chunk_count: 0,
            chunk_size: 0,
            staging_dir: None,
            staging_mode: None,
            part_sizes: Vec::new(),
            error_code: None,
            message: None,
            attempt: 0,
            quarantined_path: None,
            metadata: Value::Null,
            created_at: now,
            updated_at: now,
        }
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn journal_dir(root: &Path) -> PathBuf {
    root.join("data").join("journal")
}

pub fn journal_path(root: &Path, job_id: &str) -> PathBuf {
    journal_dir(root).join(format!("{}.json", sanitize_component(job_id)))
}

/// Atomic write of a job journal. Never fails the download: journal errors are
/// logged and swallowed by callers that cannot recover from them.
pub fn save_journal(root: &Path, journal: &mut JobJournal) -> Result<PathBuf, String> {
    journal.updated_at = unix_now();
    journal.journal_version = JOURNAL_VERSION;
    let path = journal_path(root, &journal.job_id);
    atomic_write_json(&path, journal).map_err(|e| format!("journal write failed: {e}"))?;
    Ok(path)
}

pub fn load_journal(root: &Path, job_id: &str) -> Option<JobJournal> {
    let path = journal_path(root, job_id);
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str::<JobJournal>(&raw).ok()
}

pub fn remove_journal(root: &Path, job_id: &str) {
    let _ = fs::remove_file(journal_path(root, job_id));
}

/// All journal entries, newest first. Corrupt files are skipped, never fatal.
pub fn list_journals(root: &Path) -> Vec<JobJournal> {
    let dir = journal_dir(root);
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(j) = serde_json::from_str::<JobJournal>(&raw) {
                    out.push(j);
                }
            }
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out
}

/// Mark jobs that were mid-flight when the app died as paused so the UI can
/// offer Resume instead of pretending they are still running.
pub fn recover_stale_jobs(root: &Path) -> usize {
    let mut count = 0usize;
    for mut j in list_journals(root) {
        if matches!(j.state.as_str(), "running" | "queued" | "retrying") {
            j.state = "paused".into();
            j.message = Some("interrupted by app exit; resume from journal".into());
            if save_journal(root, &mut j).is_ok() {
                count += 1;
            }
        }
    }
    count
}

/// True when every completed job in the journal carries `verified != false`.
/// Used by the sleep module's verified-gate before hibernating/shutting down.
pub fn all_completed_verified(root: &Path) -> (bool, Vec<String>) {
    let mut bad = Vec::new();
    for j in list_journals(root) {
        if j.state == "completed" && j.verified == Some(false) {
            bad.push(j.job_id);
        }
    }
    (bad.is_empty(), bad)
}

#[tauri::command]
pub fn ipc_journal_list(root_state: tauri::State<'_, crate::config::PortaConfigState>) -> Vec<JobJournal> {
    list_journals(&root_state.root)
}

#[tauri::command]
pub fn ipc_journal_get(
    root_state: tauri::State<'_, crate::config::PortaConfigState>,
    job_id: String,
) -> Option<JobJournal> {
    load_journal(&root_state.root, &job_id)
}

#[tauri::command]
pub fn ipc_journal_clear(
    root_state: tauri::State<'_, crate::config::PortaConfigState>,
    job_id: String,
) -> bool {
    let existed = journal_path(&root_state.root, &job_id).exists();
    remove_journal(&root_state.root, &job_id);
    existed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omni-journal-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn journal_round_trips_and_lists() {
        let root = temp_root("rt");
        let mut j = JobJournal::new("job-1", "http", "https://example.com/a.zip", "a.zip");
        j.state = "paused".into();
        j.downloaded_bytes = 42;
        j.part_sizes = vec![10, 20, 12];
        save_journal(&root, &mut j).unwrap();
        let got = load_journal(&root, "job-1").unwrap();
        assert_eq!(got.state, "paused");
        assert_eq!(got.downloaded_bytes, 42);
        assert_eq!(got.part_sizes, vec![10, 20, 12]);
        assert_eq!(list_journals(&root).len(), 1);
        remove_journal(&root, "job-1");
        assert!(load_journal(&root, "job-1").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_marks_running_jobs_paused_and_skips_corrupt() {
        let root = temp_root("recover");
        fs::create_dir_all(journal_dir(&root)).unwrap();
        let mut a = JobJournal::new("a", "http", "https://x/a.zip", "a.zip");
        a.state = "running".into();
        save_journal(&root, &mut a).unwrap();
        let mut b = JobJournal::new("b", "media", "https://x/b", "b.mp4");
        b.state = "completed".into();
        b.verified = Some(true);
        save_journal(&root, &mut b).unwrap();
        fs::write(journal_dir(&root).join("broken.json"), b"{not json").unwrap();
        assert_eq!(recover_stale_jobs(&root), 1);
        assert_eq!(load_journal(&root, "a").unwrap().state, "paused");
        assert_eq!(load_journal(&root, "b").unwrap().state, "completed");
        assert_eq!(list_journals(&root).len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn verified_gate_flags_unverified_completions() {
        let root = temp_root("gate");
        let mut ok = JobJournal::new("ok", "http", "https://x/a.zip", "a.zip");
        ok.state = "completed".into();
        ok.verified = Some(true);
        save_journal(&root, &mut ok).unwrap();
        assert!(all_completed_verified(&root).0);
        let mut bad = JobJournal::new("bad", "http", "https://x/b.zip", "b.zip");
        bad.state = "completed".into();
        bad.verified = Some(false);
        save_journal(&root, &mut bad).unwrap();
        let (gate, ids) = all_completed_verified(&root);
        assert!(!gate);
        assert_eq!(ids, vec!["bad".to_string()]);
        let _ = fs::remove_dir_all(&root);
    }
}
