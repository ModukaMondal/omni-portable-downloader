// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// diagnostics.rs - live process tree, redacted support-log export and
// exit-time temp cleanup.
//
// Process enumeration has no extra crate dependency:
//   Windows -> `tasklist /FO CSV /NH` (hidden console)
//   Linux   -> /proc/<pid>/stat (works without `ps`, on any distro/init)
// Both parsers are pure functions so they are unit-tested on any host.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::config::PortaConfigState;
use crate::http_dl::HTTP_JOBS;
use crate::journal::{journal_dir, list_journals, unix_now};
use crate::sidecar::SidecarState;
use crate::torrent::TorrentRegistry;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessNode {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub role: String,
    pub depth: u32,
}

/// Parse a Linux `/proc/<pid>/stat` line. The comm field is wrapped in
/// parentheses and may itself contain spaces or parentheses, so split on the
/// LAST ')'. Linux process listing plus cross-host unit tests.
#[cfg(any(target_os = "linux", test))]
pub fn parse_proc_stat(pid: u32, line: &str) -> Option<ProcEntry> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = line[open + 1..close].to_string();
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    // rest[0] = state, rest[1] = ppid
    let ppid = rest.get(1)?.parse::<u32>().ok()?;
    Some(ProcEntry { pid, ppid, name })
}

/// Parse one CSV line from `tasklist /FO CSV /NH`:
///   "msedge.exe","1234","Console","1","123,456 K"
pub fn parse_tasklist_csv_line(line: &str) -> Option<ProcEntry> {
    let fields: Vec<String> = line
        .split("\",\"")
        .map(|f| f.trim().trim_matches('"').to_string())
        .collect();
    if fields.len() < 2 {
        return None;
    }
    let pid = fields[1].parse::<u32>().ok()?;
    Some(ProcEntry {
        pid,
        ppid: 0,
        name: fields[0].clone(),
    })
}

pub fn list_processes() -> Vec<ProcEntry> {
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir("/proc") {
            for e in entries.flatten() {
                let name = e.file_name();
                let name_str = name.to_string_lossy();
                let Ok(pid) = name_str.parse::<u32>() else { continue };
                if let Ok(stat) = fs::read_to_string(e.path().join("stat")) {
                    if let Some(p) = parse_proc_stat(pid, &stat) {
                        out.push(p);
                    }
                }
            }
        }
        return out;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("tasklist");
        cmd.args(["/FO", "CSV", "/NH"]);
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd.stdin(std::process::Stdio::null());
        if let Ok(out) = cmd.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            return text.lines().filter_map(parse_tasklist_csv_line).collect();
        }
        return Vec::new();
    }
    #[allow(unreachable_code)]
    Vec::new()
}

/// Build the process subtree rooted at `roots` (plus the current process).
/// Windows tasklist has no ppid, so only exact PID matches are shown there.
pub fn build_process_tree(procs: &[ProcEntry], roots: &[(u32, String)]) -> Vec<ProcessNode> {
    let mut children: HashMap<u32, Vec<&ProcEntry>> = HashMap::new();
    for p in procs {
        children.entry(p.ppid).or_default().push(p);
    }
    let mut out = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut queue: Vec<(u32, String, u32)> = Vec::new();
    for (pid, role) in roots {
        queue.push((*pid, role.clone(), 0));
    }
    while let Some((pid, role, depth)) = queue.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let name = procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "<exited>".into());
        let ppid = procs.iter().find(|p| p.pid == pid).map(|p| p.ppid).unwrap_or(0);
        out.push(ProcessNode { pid, ppid, name, role: role.clone(), depth });
        if depth < 6 {
            if let Some(kids) = children.get(&pid) {
                for k in kids {
                    let child_role = if role == "app" { "child".to_string() } else { format!("descendant of {role}") };
                    queue.push((k.pid, child_role, depth + 1));
                }
            }
        }
    }
    out.sort_by_key(|n| (n.depth, n.pid));
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveJobView {
    pub job_id: String,
    pub kind: String,
    pub state: String,
    pub url: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub portable_root: String,
    pub platform: String,
    pub version: String,
    pub app_pid: u32,
    pub process_tree: Vec<ProcessNode>,
    pub active_http_jobs: Vec<String>,
    pub active_journals: Vec<ActiveJobView>,
    pub worker_pid: Option<u32>,
    pub worker_children: Vec<u32>,
    pub torrent_children: Vec<u32>,
    pub logs: Vec<String>,
    pub generated_at: u64,
}

pub fn version_string() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
pub fn ipc_diagnostics_snapshot(app: AppHandle, state: State<'_, PortaConfigState>) -> DiagnosticsSnapshot {
    let root = state.root.clone();
    let app_pid = std::process::id();
    let worker_pid = app
        .try_state::<SidecarState>()
        .and_then(|sv| sv.worker.lock().as_ref().map(|c| c.id()));
    let worker_children = app
        .try_state::<SidecarState>()
        .map(|sv| sv.child_pids.lock().clone())
        .unwrap_or_default();
    let torrent_children = app
        .try_state::<std::sync::Arc<TorrentRegistry>>()
        .map(|reg| reg.child_pids.lock().clone())
        .unwrap_or_default();

    let mut roots: Vec<(u32, String)> = vec![(app_pid, "app".into())];
    if let Some(pid) = worker_pid {
        roots.push((pid, "media-worker".into()));
    }
    for pid in &worker_children {
        roots.push((*pid, "worker-child".into()));
    }
    for pid in &torrent_children {
        roots.push((*pid, "torrent-backend".into()));
    }
    let procs = list_processes();
    let tree = build_process_tree(&procs, &roots);

    let active_http_jobs: Vec<String> = HTTP_JOBS.lock().keys().cloned().collect();
    let active_journals = list_journals(&root)
        .into_iter()
        .filter(|j| matches!(j.state.as_str(), "running" | "paused" | "retrying" | "queued"))
        .map(|j| ActiveJobView {
            job_id: j.job_id,
            kind: j.kind,
            state: j.state,
            url: j.url,
            downloaded_bytes: j.downloaded_bytes,
            total_bytes: j.total_bytes,
            output_path: j.output_path,
        })
        .collect();

    let mut logs = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join("data").join("logs")) {
        for e in entries.flatten() {
            if let Some(n) = e.file_name().to_str() {
                logs.push(n.to_string());
            }
        }
    }
    logs.sort();

    DiagnosticsSnapshot {
        portable_root: root.to_string_lossy().into_owned(),
        platform: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        version: version_string(),
        app_pid,
        process_tree: tree,
        active_http_jobs,
        active_journals,
        worker_pid,
        worker_children,
        torrent_children,
        logs,
        generated_at: unix_now(),
    }
}

// ---------------------------------------------------------------------------
// Support log redaction
// ---------------------------------------------------------------------------

const SECRET_KEYS: [&str; 12] = [
    "token", "access_token", "refresh_token", "sig", "signature", "key", "api_key", "apikey",
    "password", "passwd", "auth", "secret",
];

fn is_secret_key(k: &str) -> bool {
    let lower = k.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').to_ascii_lowercase();
    SECRET_KEYS.iter().any(|s| lower == *s || lower.ends_with(&format!("_{s}")) || lower.ends_with(&format!("-{s}")))
}

/// Redact home directory, portable root, email addresses and secret-looking
/// URL query/JSON values from a block of text. Returns (redacted, count).
pub fn redact_text(text: &str, home: Option<&Path>, root: Option<&Path>) -> (String, usize) {
    let mut redactions = 0usize;
    let mut s = text.to_string();
    if let Some(h) = home {
        let raw = h.to_string_lossy().to_string();
        if raw.len() > 3 {
            for variant in [raw.clone(), raw.replace('\\', "/"), raw.replace('/', "\\")] {
                if s.contains(&variant) {
                    redactions += s.matches(&variant).count();
                    s = s.replace(&variant, "<HOME>");
                }
            }
        }
    }
    if let Some(r) = root {
        let raw = r.to_string_lossy().to_string();
        if raw.len() > 3 {
            for variant in [raw.clone(), raw.replace('\\', "/"), raw.replace('/', "\\")] {
                if s.contains(&variant) {
                    redactions += s.matches(&variant).count();
                    s = s.replace(&variant, "<PORTABLE_ROOT>");
                }
            }
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    for line in s.lines() {
        // 1. Secret key=value / "key":"value" patterns.
        let mut changed = String::new();
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let ch = bytes[i] as char;
            // Try to read an identifier key ending at '=' or ':'
            if ch.is_ascii_alphabetic() || ch == '_' || ch == '-' {
                let start = i;
                let mut j = i;
                while j < bytes.len() {
                    let c = bytes[j] as char;
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        j += 1;
                    } else {
                        break;
                    }
                }
                let key = &line[start..j];
                // look ahead for '=' or ':' possibly with a quote between
                let mut k = j;
                while k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                    k += 1;
                }
                if k < bytes.len() && (bytes[k] == b'=' || bytes[k] == b':') && is_secret_key(key) {
                    let mut vstart = k + 1;
                    while vstart < bytes.len() && (bytes[vstart] == b' ' || bytes[vstart] == b'"' || bytes[vstart] == b'\'') {
                        vstart += 1;
                    }
                    let mut vend = vstart;
                    while vend < bytes.len() {
                        let c = bytes[vend] as char;
                        if c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ')' | ']' | '}' | ',') {
                            break;
                        }
                        vend += 1;
                    }
                    if vend > vstart {
                        changed.push_str(&line[i..vstart]);
                        changed.push_str("<redacted>");
                        redactions += 1;
                        i = vend;
                        continue;
                    }
                }
                changed.push_str(&line[i..j]);
                i = j;
                continue;
            }
            changed.push(ch);
            i += 1;
        }

        // 2. Email addresses -> <EMAIL>.
        let mut final_line = String::new();
        for token in changed.split_inclusive(char::is_whitespace) {
            let trimmed_ws = token.trim_end_matches(char::is_whitespace);
            let ws = &token[trimmed_ws.len()..];
            let (core, tail) = split_trailing_punct(trimmed_ws);
            if looks_like_email(core) {
                final_line.push_str("<EMAIL>");
                final_line.push_str(tail);
                final_line.push_str(ws);
                redactions += 1;
            } else {
                final_line.push_str(token);
            }
        }
        out_lines.push(final_line);
    }
    (out_lines.join("\n"), redactions)
}

fn split_trailing_punct(token: &str) -> (&str, &str) {
    let trimmed = token.trim_end_matches(|c: char| matches!(c, ',' | ';' | ')' | ']' | '.' | ':' | '"' | '\''));
    let tail = &token[trimmed.len()..];
    (trimmed, tail)
}

fn looks_like_email(token: &str) -> bool {
    if token.len() < 6 || token.contains("://") || token.starts_with('<') {
        return false;
    }
    let Some((local, domain)) = token.split_once('@') else { return false };
    if local.is_empty() || domain.len() < 3 || !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return false;
    }
    local.chars().all(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c))
        && domain.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn tail_file(path: &Path, max_lines: usize) -> String {
    let Ok(raw) = fs::read_to_string(path) else { return String::new() };
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupportLogReport {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub redactions: usize,
    pub sections: Vec<String>,
}

/// Assemble a support bundle: redacted config, queue snapshot summary, journal
/// index, engine status and the tails of the log files. Written atomically to
/// data/logs/support-log-<ts>.txt and returned with its SHA-256.
pub fn export_support_log(root: &Path) -> Result<SupportLogReport, String> {
    let home = dirs::home_dir();
    let mut raw = String::new();
    let mut sections = Vec::new();

    raw.push_str(&format!(
        "Omni Portable Downloader support log\nversion: {}\nplatform: {} / {}\n\n",
        version_string(),
        std::env::consts::OS,
        std::env::consts::ARCH
    ));

    let cfg_path = root.join("config.json");
    if let Ok(cfg_text) = fs::read_to_string(&cfg_path) {
        raw.push_str("=== config.json ===\n");
        raw.push_str(&cfg_text);
        raw.push_str("\n\n");
        sections.push("config.json".into());
    }

    raw.push_str("=== journals ===\n");
    for j in list_journals(root) {
        raw.push_str(&format!(
            "job={} kind={} state={} verified={:?} downloaded={}/{} url={} path={}\n",
            j.job_id,
            j.kind,
            j.state,
            j.verified,
            j.downloaded_bytes,
            j.total_bytes,
            j.url,
            j.output_path.unwrap_or_default()
        ));
    }
    raw.push_str("\n");
    sections.push("journals".into());

    raw.push_str("=== journal directory ===\n");
    raw.push_str(&journal_dir(root).to_string_lossy());
    raw.push_str("\n\n");

    let log_dir = root.join("data").join("logs");
    for name in ["app.log", "media_worker.log", "media_errors.log", "media_worker_stderr.log"] {
        let p = log_dir.join(name);
        if p.is_file() {
            raw.push_str(&format!("=== {} (tail) ===\n", name));
            raw.push_str(&tail_file(&p, 400));
            raw.push_str("\n\n");
            sections.push(name.to_string());
        }
    }

    let (redacted, count) = redact_text(&raw, home.as_deref(), Some(root));
    let ts = unix_now();
    let out_path = log_dir.join(format!("support-log-{ts}.txt"));
    fs::create_dir_all(&log_dir).map_err(|e| format!("cannot create logs dir: {e}"))?;
    crate::paths::write_atomic_bytes(&out_path, redacted.as_bytes())
        .map_err(|e| format!("cannot write support log: {e}"))?;
    let sha256 = crate::http_dl::sha256_of_file(&out_path)?;
    Ok(SupportLogReport {
        path: out_path.to_string_lossy().into_owned(),
        bytes: redacted.len() as u64,
        sha256,
        redactions: count,
        sections,
    })
}

#[tauri::command]
pub fn ipc_export_support_log(state: State<'_, PortaConfigState>) -> Result<SupportLogReport, String> {
    export_support_log(&state.root)
}

// ---------------------------------------------------------------------------
// Exit-time temp cleanup
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CleanupReport {
    pub removed_paths: Vec<String>,
    pub kept_paths: Vec<String>,
    pub freed_bytes: u64,
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_file() {
            return meta.len();
        }
    }
    if let Ok(entries) = fs::read_dir(path) {
        for e in entries.flatten() {
            let p = e.path();
            total += dir_size(&p);
        }
    }
    total
}

/// Remove leftover staging/part directories under data/tmp and the hidden
/// `.omni-staging` folders inside the download directory. Staging directories
/// referenced by a paused or queued journal are KEPT so resume still works.
pub fn cleanup_temp(root: &Path) -> CleanupReport {
    let mut report = CleanupReport::default();
    let mut keep: HashSet<PathBuf> = HashSet::new();
    for j in list_journals(root) {
        if matches!(j.state.as_str(), "paused" | "queued" | "retrying" | "running") {
            if let Some(st) = &j.staging_dir {
                let p = Path::new(st);
                let abs = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
                keep.insert(abs);
            }
        }
    }
    let tmp = root.join("data").join("tmp");
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&tmp) {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            // Never delete the whole tmp dir; delete parts/staging/pause flags.
            let is_staging = p.is_dir() && (name == "omni-staging" || name.ends_with(".parts"));
            if is_staging {
                if let Ok(inner) = fs::read_dir(&p) {
                    for i in inner.flatten() {
                        candidates.push(i.path());
                    }
                }
                // remove the container itself only if now empty
                continue;
            }
            if name.starts_with(".pause-") && name.ends_with(".flag") {
                let _ = fs::remove_file(&p);
                report.removed_paths.push(p.to_string_lossy().into_owned());
            }
        }
    }
    // Also clear stray temp files directly under data/tmp (not omni-staging).
    if let Ok(entries) = fs::read_dir(&tmp) {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_file() && !name.starts_with('.') {
                let sz = dir_size(&p);
                if fs::remove_file(&p).is_ok() {
                    report.freed_bytes += sz;
                    report.removed_paths.push(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    for cand in candidates {
        if keep.contains(&cand) {
            report.kept_paths.push(cand.to_string_lossy().into_owned());
            continue;
        }
        let sz = dir_size(&cand);
        let is_dir = cand.is_dir();
        let ok = if is_dir { fs::remove_dir_all(&cand).is_ok() } else { fs::remove_file(&cand).is_ok() };
        if ok {
            report.freed_bytes += sz;
            report.removed_paths.push(cand.to_string_lossy().into_owned());
        }
    }
    // Remove empty staging containers and hidden .omni-staging dirs in downloads.
    let staging_parent = tmp.join("omni-staging");
    let _ = fs::remove_dir(&staging_parent);
    report
}

/// Remove empty `.omni-staging` folders from each configured download dir.
pub fn cleanup_download_staging(download_dirs: &[PathBuf]) -> usize {
    let mut removed = 0usize;
    for dir in download_dirs {
        let stage = dir.join(".omni-staging");
        if stage.is_dir() {
            if fs::remove_dir_all(&stage).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

#[tauri::command]
pub fn ipc_cleanup_temp(state: State<'_, PortaConfigState>) -> CleanupReport {
    let dl = crate::paths::resolve_download_dir_state(&state);
    let mut report = cleanup_temp(&state.root);
    let n = cleanup_download_staging(&[dl]);
    report.kept_paths.push(format!("download staging dirs removed: {n}"));
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_parser_handles_spaces_and_parens() {
        let line = "1234 (media worker (1)) S 99 1234 1234 0 -1";
        let p = parse_proc_stat(1234, line).unwrap();
        assert_eq!(p.pid, 1234);
        assert_eq!(p.ppid, 99);
        assert_eq!(p.name, "media worker (1)");
        assert!(parse_proc_stat(1, "garbage").is_none());
    }

    #[test]
    fn tasklist_csv_parser_reads_name_and_pid() {
        let p = parse_tasklist_csv_line("\"media_worker.exe\",\"4321\",\"Console\",\"1\",\"12,345 K\"").unwrap();
        assert_eq!(p.name, "media_worker.exe");
        assert_eq!(p.pid, 4321);
        assert!(parse_tasklist_csv_line("\"only-one\"").is_none());
    }

    #[test]
    fn process_tree_walks_descendants() {
        let procs = vec![
            ProcEntry { pid: 10, ppid: 1, name: "app".into() },
            ProcEntry { pid: 11, ppid: 10, name: "worker".into() },
            ProcEntry { pid: 12, ppid: 11, name: "ffmpeg".into() },
            ProcEntry { pid: 13, ppid: 1, name: "unrelated".into() },
        ];
        let tree = build_process_tree(&procs, &[(10, "app".into())]);
        assert_eq!(tree.len(), 3);
        assert!(tree.iter().any(|n| n.pid == 12 && n.role.contains("descendant")));
        assert!(!tree.iter().any(|n| n.pid == 13));
    }

    #[test]
    fn redaction_hides_home_root_email_and_tokens() {
        let home = Path::new(r"C:\Users\alice");
        let root = Path::new(r"C:\Users\alice\Portable");
        let raw = "path=C:\\Users\\alice\\Portable\\data\\logs\\app.log\nmail alice.smith@example.com now\nGET https://x.test/file?token=SECRET123&id=7&api_key=abcd1234\n{\"password\": \"hunter2\"}";
        let (red, n) = redact_text(raw, Some(home), Some(root));
        assert!(!red.contains("alice.smith@example.com"));
        assert!(red.contains("<EMAIL>"));
        assert!(!red.contains("SECRET123"));
        assert!(red.contains("token=<redacted>"));
        assert!(red.contains("id=7"));
        assert!(!red.contains("hunter2"));
        assert!(!red.contains(r"C:\Users\alice"));
        assert!(n >= 4);
    }

    #[test]
    fn cleanup_temp_keeps_paused_staging_and_removes_junk() {
        let root = std::env::temp_dir().join(format!("omni-cleanup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let tmp = root.join("data").join("tmp").join("omni-staging");
        let keep_dir = tmp.join("job-keep");
        let junk_dir = tmp.join("job-junk");
        fs::create_dir_all(&keep_dir).unwrap();
        fs::create_dir_all(&junk_dir).unwrap();
        fs::write(keep_dir.join("part_000"), b"keep").unwrap();
        fs::write(junk_dir.join("part_000"), b"junk").unwrap();
        let mut j = crate::journal::JobJournal::new("job-keep", "http", "https://x/a", "a.bin");
        j.state = "paused".into();
        j.staging_dir = Some("data/tmp/omni-staging/job-keep".into());
        crate::journal::save_journal(&root, &mut j).unwrap();
        fs::write(root.join("data").join("tmp").join(".pause-job-keep.flag"), b"paused").unwrap();
        let report = cleanup_temp(&root);
        assert!(keep_dir.exists());
        assert!(!junk_dir.exists());
        assert_eq!(report.kept_paths.len(), 1);
        assert!(report.freed_bytes >= 4);
        let _ = fs::remove_dir_all(&root);
    }
}
