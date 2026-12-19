// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, State};

// `#[serde(default)]` on every config struct keeps older config.json files
// (missing the v2.0.0 upgrade fields) loading cleanly: missing keys fall back
// to the Default impls below instead of failing deserialization and resetting
// the user's whole configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PortaConfig {
    pub download_directory: String,
    pub filename_template: String,
    pub clipboard_watcher: bool,
    pub default_mode: String,
    pub video: VideoCfg,
    pub audio: AudioCfg,
    pub engine: EngineCfg,
    pub sleep_module: SleepCfg,
    /// Language pack code for cache_locale_engine (data/locales/<code>.json).
    pub locale: String,
    /// Active config profile name ("custom" or a built-in/manifest profile).
    pub active_profile: String,
    /// Warn before queueing a duplicate URL or expected SHA-256.
    pub duplicate_warning: bool,
    /// Retry attempts for transient HTTP/network failures (1..=10).
    pub retry_max_attempts: u32,
    /// Compute and check SHA-256 after every HTTP download.
    pub post_download_verify: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoCfg {
    pub container: String,
    pub resolution: String,
    pub prefer_60fps: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioCfg {
    pub format: String,
    pub bitrate: String,
    pub sample_rate: u32,
    pub normalize_loudness: bool,
    pub embed_thumbnail: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineCfg {
    pub max_concurrent_jobs: u32,
    pub http_chunks_per_file: u32,
    pub speed_limit_kbps: u64,
    pub torrent_enable_dht: bool,
    /// Default scheduling lane for new jobs: high | normal | low.
    pub default_priority: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SleepCfg {
    pub enabled: bool,
    pub countdown_seconds: u32,
    pub trigger: String,
    pub cancel_on_failure: bool,
    /// Power action after the countdown: sleep | hibernate | shutdown.
    pub action: String,
    /// Verified-gate: refuse to run the action while a completed job failed
    /// post-download verification (quarantined / checksum mismatch).
    pub require_all_verified: bool,
}

impl Default for VideoCfg {
    fn default() -> Self {
        Self {
            container: "mp4".into(),
            resolution: "1080".into(),
            prefer_60fps: true,
        }
    }
}

impl Default for AudioCfg {
    fn default() -> Self {
        Self {
            format: "mp3".into(),
            bitrate: "320".into(),
            sample_rate: 48_000,
            normalize_loudness: false,
            embed_thumbnail: true,
        }
    }
}

impl Default for EngineCfg {
    fn default() -> Self {
        Self {
            max_concurrent_jobs: 3,
            http_chunks_per_file: 8,
            speed_limit_kbps: 0,
            torrent_enable_dht: true,
            default_priority: "normal".into(),
        }
    }
}

impl Default for SleepCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            countdown_seconds: 45,
            trigger: "on_queue_idle".into(),
            cancel_on_failure: true,
            action: "sleep".into(),
            require_all_verified: true,
        }
    }
}

impl Default for PortaConfig {
    fn default() -> Self {
        Self {
            download_directory: "./data/downloads".into(),
            filename_template: "{title} [{quality}].{ext}".into(),
            clipboard_watcher: true,
            default_mode: "video".into(),
            video: VideoCfg::default(),
            audio: AudioCfg::default(),
            engine: EngineCfg::default(),
            sleep_module: SleepCfg::default(),
            locale: "en".into(),
            active_profile: "custom".into(),
            duplicate_warning: true,
            retry_max_attempts: 4,
            post_download_verify: true,
        }
    }
}

/// Clamp / fall back out-of-range or unknown enum values so a hand-edited
/// config.json or a partial UI patch cannot wedge the engine.
pub fn sanitize_config(cfg: &mut PortaConfig) {
    let defaults = PortaConfig::default();
    if cfg.download_directory.trim().is_empty() {
        cfg.download_directory = defaults.download_directory;
    }
    if cfg.filename_template.trim().is_empty() {
        cfg.filename_template = defaults.filename_template;
    }
    if !matches!(cfg.default_mode.as_str(), "video" | "audio") {
        cfg.default_mode = defaults.default_mode;
    }
    if !matches!(
        cfg.video.container.as_str(),
        "mp4" | "mkv" | "webm" | "mov" | "avi"
    ) {
        cfg.video.container = defaults.video.container;
    }
    if !matches!(
        cfg.video.resolution.as_str(),
        "2160" | "4k" | "1440" | "1080" | "720" | "480" | "360" | "240" | "144" | "best"
    ) {
        cfg.video.resolution = defaults.video.resolution;
    }
    if !matches!(
        cfg.audio.format.as_str(),
        "mp3" | "m4a" | "aac" | "opus" | "ogg" | "flac" | "wav" | "best"
    ) {
        cfg.audio.format = defaults.audio.format;
    }
    if !matches!(
        cfg.audio.bitrate.as_str(),
        "64" | "96" | "128" | "192" | "256" | "320"
    ) {
        cfg.audio.bitrate = defaults.audio.bitrate;
    }
    if !matches!(cfg.audio.sample_rate, 22050 | 44100 | 48000 | 96000) {
        cfg.audio.sample_rate = defaults.audio.sample_rate;
    }
    if cfg.engine.max_concurrent_jobs == 0 {
        cfg.engine.max_concurrent_jobs = 1;
    } else if cfg.engine.max_concurrent_jobs > 16 {
        cfg.engine.max_concurrent_jobs = 16;
    }
    if cfg.engine.http_chunks_per_file == 0 {
        cfg.engine.http_chunks_per_file = 1;
    } else if cfg.engine.http_chunks_per_file > 32 {
        cfg.engine.http_chunks_per_file = 32;
    }
    if cfg.engine.speed_limit_kbps > 10_000_000 {
        cfg.engine.speed_limit_kbps = 10_000_000;
    }
    if cfg.sleep_module.countdown_seconds == 0 {
        cfg.sleep_module.countdown_seconds = 1;
    } else if cfg.sleep_module.countdown_seconds > 3600 {
        cfg.sleep_module.countdown_seconds = 3600;
    }
    if !matches!(
        cfg.sleep_module.trigger.as_str(),
        "on_queue_idle" | "after_complete" | "manual"
    ) {
        cfg.sleep_module.trigger = defaults.sleep_module.trigger;
    }
    if !matches!(cfg.sleep_module.action.as_str(), "sleep" | "hibernate" | "shutdown") {
        cfg.sleep_module.action = defaults.sleep_module.action;
    }
    if cfg.retry_max_attempts == 0 {
        cfg.retry_max_attempts = 1;
    } else if cfg.retry_max_attempts > 10 {
        cfg.retry_max_attempts = 10;
    }
    if !matches!(cfg.engine.default_priority.as_str(), "high" | "normal" | "low") {
        cfg.engine.default_priority = defaults.engine.default_priority;
    }
    let locale_ok = !cfg.locale.is_empty()
        && cfg.locale.len() <= 16
        && cfg
            .locale
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !locale_ok {
        cfg.locale = defaults.locale;
    }
    let profile = cfg.active_profile.trim().to_string();
    if profile.is_empty() || profile.len() > 48 {
        cfg.active_profile = defaults.active_profile;
    } else {
        cfg.active_profile = profile;
    }
}

/// Recursively merge a partial JSON object into the serialized current config
/// so patching `{ "video": { "container": "mkv" } }` keeps resolution and
/// prefer_60fps instead of failing deserialization / wiping siblings.
pub fn deep_merge(base: &mut Value, patch: &Value) -> Result<(), String> {
    let (Some(base_obj), Some(patch_obj)) = (base.as_object_mut(), patch.as_object()) else {
        return Err("config patch must be a JSON object".into());
    };
    for (k, v) in patch_obj {
        match base_obj.get_mut(k) {
            Some(slot) if slot.is_object() && v.is_object() => deep_merge(slot, v)?,
            Some(slot) => *slot = v.clone(),
            None => {
                base_obj.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(())
}

pub struct PortaConfigState {
    pub root: PathBuf,
    pub cfg: Mutex<PortaConfig>,
    pub queue_snapshot: Mutex<Value>,
}

impl PortaConfigState {
    pub fn load(root: &Path) -> std::io::Result<Self> {
        let path = root.join("config.json");
        let mut needs_rewrite = false;
        let cfg = if path.exists() {
            let raw = fs::read_to_string(&path)?;
            match serde_json::from_str::<PortaConfig>(&raw) {
                Ok(mut c) => {
                    let before = serde_json::to_string(&c).unwrap_or_default();
                    sanitize_config(&mut c);
                    let after = serde_json::to_string(&c).unwrap_or_default();
                    if before != after {
                        needs_rewrite = true;
                    }
                    c
                }
                Err(_) => {
                    needs_rewrite = true;
                    let mut c = PortaConfig::default();
                    sanitize_config(&mut c);
                    c
                }
            }
        } else {
            let mut cfg = PortaConfig::default();
            sanitize_config(&mut cfg);
            atomic_write_json(&path, &cfg)?;
            cfg
        };
        if needs_rewrite {
            let _ = atomic_write_json(&path, &cfg);
        }

        let q_path = root.join("data").join("queue.json");
        let queue_snapshot = if q_path.exists() {
            fs::read_to_string(&q_path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .filter(|v| v.is_array())
                .unwrap_or_else(|| Value::Array(vec![]))
        } else {
            let empty = Value::Array(vec![]);
            let _ = atomic_write_json(&q_path, &empty);
            empty
        };

        Ok(Self {
            root: root.to_path_buf(),
            cfg: Mutex::new(cfg),
            queue_snapshot: Mutex::new(queue_snapshot),
        })
    }

    pub fn flush_atomic(&self) -> std::io::Result<()> {
        let cfg = self.cfg.lock().unwrap().clone();
        atomic_write_json(&self.root.join("config.json"), &cfg)
    }

    pub fn flush_queue_atomic(&self) -> std::io::Result<()> {
        let snap = self.queue_snapshot.lock().unwrap().clone();
        atomic_write_json(&self.root.join("data").join("queue.json"), &snap)
    }
}

pub fn resolve_portable_root(_app: &AppHandle) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent.ends_with("debug") || parent.ends_with("release") {
                let mut cursor = parent.to_path_buf();
                for _ in 0..6 {
                    if cursor.join("Cargo.toml").exists() {
                        return cursor;
                    }
                    cursor = match cursor.parent() {
                        Some(p) => p.to_path_buf(),
                        None => break,
                    };
                }
            }
            return parent.to_path_buf();
        }
    }
    PathBuf::from(".")
}

pub fn ensure_data_tree(root: &Path) -> std::io::Result<()> {
    for sub in [
        "data/downloads",
        "data/torrents",
        "data/logs",
        "data/tmp",
        "data/tmp/omni-staging",
        "data/webview",
        "data/journal",
        "data/quarantine",
        "data/profiles",
        "data/locales",
        "data/manifests",
        "data/diagnostics",
        "bin",
    ] {
        fs::create_dir_all(root.join(sub))?;
    }
    Ok(())
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn atomic_write_text(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), seq));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // Windows rename refuses to replace an existing destination; fall
            // back to remove-then-rename and surface the real error if that fails.
            if path.exists() {
                if let Err(e) = fs::remove_file(path) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                match fs::rename(&tmp, path) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        Err(e)
                    }
                }
            } else {
                let _ = fs::remove_file(&tmp);
                Err(first_err)
            }
        }
    }
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let body = serde_json::to_string_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write_text(path, &body)
}

#[tauri::command]
pub fn ipc_get_config(state: State<'_, PortaConfigState>) -> Value {
    serde_json::to_value(&*state.cfg.lock().unwrap()).unwrap_or_default()
}

#[tauri::command]
pub fn ipc_set_config(state: State<'_, PortaConfigState>, patch: Value) -> Result<Value, String> {
    apply_config_patch(&state, patch)
}

/// Shared patch path for `ipc_set_config` and profile loading. Validates,
/// sanitizes, flushes atomically, then commits in memory.
pub fn apply_config_patch(state: &PortaConfigState, patch: Value) -> Result<Value, String> {
    if !patch.is_object() {
        return Err("config patch must be a JSON object".into());
    }
    let mut current = state.cfg.lock().unwrap();
    let mut merged = serde_json::to_value(&*current).map_err(|e| e.to_string())?;
    deep_merge(&mut merged, &patch)?;
    let mut new_cfg: PortaConfig =
        serde_json::from_value(merged).map_err(|e| format!("invalid config value: {e}"))?;
    sanitize_config(&mut new_cfg);
    // Flush before committing in memory: if the atomic write fails, the old
    // config stays active so UI and disk never diverge.
    atomic_write_json(&state.root.join("config.json"), &new_cfg)
        .map_err(|e| format!("config save failed: {e}"))?;
    *current = new_cfg.clone();
    Ok(serde_json::to_value(new_cfg).unwrap_or_default())
}

#[tauri::command]
pub fn ipc_reset_config(state: State<'_, PortaConfigState>) -> Result<Value, String> {
    let mut fresh = PortaConfig::default();
    sanitize_config(&mut fresh);
    atomic_write_json(&state.root.join("config.json"), &fresh)
        .map_err(|e| format!("config reset failed: {e}"))?;
    *state.cfg.lock().unwrap() = fresh.clone();
    Ok(serde_json::to_value(fresh).unwrap_or_default())
}

#[tauri::command]
pub fn ipc_save_queue_snapshot(state: State<'_, PortaConfigState>, items: Value) -> Result<(), String> {
    if !items.is_array() {
        return Err("queue snapshot must be a JSON array".into());
    }
    let mut snap = state.queue_snapshot.lock().unwrap();
    atomic_write_json(&state.root.join("data").join("queue.json"), &items)
        .map_err(|e| format!("queue snapshot save failed: {e}"))?;
    *snap = items;
    Ok(())
}

#[tauri::command]
pub fn ipc_load_queue_snapshot(state: State<'_, PortaConfigState>) -> Value {
    state.queue_snapshot.lock().unwrap().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_accepts_ui_option_sets() {
        let mut c = PortaConfig::default();
        c.video.container = "mov".into();
        c.video.resolution = "240".into();
        c.audio.format = "ogg".into();
        sanitize_config(&mut c);
        assert_eq!(c.video.container, "mov");
        assert_eq!(c.video.resolution, "240");
        assert_eq!(c.audio.format, "ogg");
        c.video.container = "avi".into();
        sanitize_config(&mut c);
        assert_eq!(c.video.container, "avi");
    }

    #[test]
    fn sanitize_clamps_out_of_range_values() {
        let mut c = PortaConfig::default();
        c.default_mode = "gif".into();
        c.video.container = "bogus".into();
        c.engine.max_concurrent_jobs = 0;
        c.engine.http_chunks_per_file = 999;
        c.engine.speed_limit_kbps = 99_999_999;
        c.sleep_module.countdown_seconds = 0;
        c.sleep_module.trigger = "weird".into();
        sanitize_config(&mut c);
        assert_eq!(c.default_mode, "video");
        assert_eq!(c.video.container, "mp4");
        assert_eq!(c.engine.max_concurrent_jobs, 1);
        assert_eq!(c.engine.http_chunks_per_file, 32);
        assert_eq!(c.engine.speed_limit_kbps, 10_000_000);
        assert_eq!(c.sleep_module.countdown_seconds, 1);
        assert_eq!(c.sleep_module.trigger, "on_queue_idle");
    }

    #[test]
    fn deep_merge_keeps_sibling_nested_fields() {
        let mut base = serde_json::to_value(PortaConfig::default()).unwrap();
        let patch = serde_json::json!({"video": {"container": "mkv"}});
        deep_merge(&mut base, &patch).unwrap();
        let cfg: PortaConfig = serde_json::from_value(base).unwrap();
        assert_eq!(cfg.video.container, "mkv");
        assert_eq!(cfg.video.resolution, "1080");
        assert!(cfg.video.prefer_60fps);
    }

    #[test]
    fn legacy_config_without_new_fields_parses_with_defaults() {
        let legacy = serde_json::json!({
            "download_directory": "./data/downloads",
            "filename_template": "{title}.{ext}",
            "clipboard_watcher": true,
            "default_mode": "video",
            "video": { "container": "mp4", "resolution": "1080", "prefer_60fps": true },
            "audio": { "format": "mp3", "bitrate": "320", "sample_rate": 48000, "normalize_loudness": false, "embed_thumbnail": true },
            "engine": { "max_concurrent_jobs": 3, "http_chunks_per_file": 8, "speed_limit_kbps": 0, "torrent_enable_dht": true },
            "sleep_module": { "enabled": false, "countdown_seconds": 45, "trigger": "on_queue_idle", "cancel_on_failure": true }
        });
        let mut c: PortaConfig = serde_json::from_value(legacy).unwrap();
        sanitize_config(&mut c);
        assert_eq!(c.locale, "en");
        assert_eq!(c.sleep_module.action, "sleep");
        assert!(c.sleep_module.require_all_verified);
        assert_eq!(c.engine.default_priority, "normal");
        assert_eq!(c.retry_max_attempts, 4);
        assert_eq!(c.active_profile, "custom");
    }

    #[test]
    fn sanitize_normalizes_new_upgrade_fields() {
        let mut c = PortaConfig::default();
        c.locale = "../bad locale".into();
        c.sleep_module.action = "explode".into();
        c.engine.default_priority = "urgent".into();
        c.retry_max_attempts = 99;
        c.active_profile = "   ".into();
        sanitize_config(&mut c);
        assert_eq!(c.locale, "en");
        assert_eq!(c.sleep_module.action, "sleep");
        assert_eq!(c.engine.default_priority, "normal");
        assert_eq!(c.retry_max_attempts, 10);
        assert_eq!(c.active_profile, "custom");
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let dir = std::env::temp_dir().join(format!("omni-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        atomic_write_text(&path, "first").unwrap();
        atomic_write_text(&path, "second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        let _ = fs::remove_dir_all(&dir);
    }
}
