// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// locale.rs - cache_locale_engine.
//
// Language packs are plain JSON maps under ./data/locales/<code>.json. The
// engine keeps a parsed cache in memory, always overlays the built-in English
// strings as the fallback layer, and returns the merged map with a `fallback`
// flag so the UI can show which keys came from the base pack. Writes are
// atomic, and locale codes are restricted to [A-Za-z0-9_-]{1,16} so a pack can
// never traverse outside data/locales/.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tauri::State;

use crate::paths::write_atomic_bytes;

pub const DEFAULT_LOCALE: &str = "en";

pub struct LocaleEngine {
    pub root: PathBuf,
    cache: Mutex<HashMap<String, Map<String, Value>>>,
}

pub fn valid_locale_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 16
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Built-in English base pack. Every UI key the app renders has an entry here
/// so a missing or partial locale file degrades to readable English.
pub fn builtin_en() -> Map<String, Value> {
    let pairs: &[(&str, &str)] = &[
        ("app.title", "Omni Portable Downloader"),
        ("nav.queue", "Queue"),
        ("nav.history", "History"),
        ("nav.settings", "Settings"),
        ("nav.diagnostics", "Diagnostics"),
        ("queue.empty", "Nothing queued yet. Paste a link above."),
        ("queue.openFolder", "Open Folder"),
        ("queue.copyPath", "Copy Path"),
        ("queue.updateLink", "Update Download Link"),
        ("queue.retry", "Retry"),
        ("queue.pause", "Pause"),
        ("queue.resume", "Resume"),
        ("queue.cancel", "Cancel"),
        ("queue.priority", "Priority"),
        ("queue.speedLimit", "Speed limit (KB/s)"),
        ("queue.duplicate", "Duplicate link already in the queue"),
        ("queue.retrying", "Retrying"),
        ("settings.downloadDir", "Download folder"),
        ("settings.browse", "Browse..."),
        ("settings.resetDefault", "Reset to Portable Default"),
        ("settings.maxConcurrent", "Max concurrent jobs"),
        ("settings.globalSpeed", "Global speed limit (KB/s, 0 = unlimited)"),
        ("settings.locale", "Language"),
        ("sleep.title", "Sleep module"),
        ("sleep.sleep", "Sleep"),
        ("sleep.hibernate", "Hibernate"),
        ("sleep.shutdown", "Shut down"),
        ("sleep.verifyGate", "Only when every completed job verified"),
        ("history.title", "Completed downloads"),
        ("history.missing", "File is no longer at the recorded path"),
        ("diagnostics.title", "Diagnostics"),
        ("diagnostics.exportSupport", "Export redacted support log"),
        ("diagnostics.processTree", "Live process tree"),
        ("profiles.title", "Config profiles"),
        ("errors.EXPIRED_LINK", "Link expired or removed - use Update Download Link"),
        ("errors.UPDATE_LINK_REQUIRED", "The server rejected this URL; rebind a fresh link"),
        ("errors.CHECKSUM_MISMATCH", "SHA-256 mismatch - file moved to quarantine"),
        ("errors.QUARANTINED", "Corrupt output quarantined"),
        ("errors.DUPLICATE_URL", "Duplicate URL or hash"),
        ("errors.RETRY_BACKOFF", "Waiting before retry"),
        ("errors.CANCELLED", "Cancelled"),
    ];
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), Value::String((*v).to_string()));
    }
    m
}

fn read_locale_file(root: &Path, code: &str) -> Option<Map<String, Value>> {
    let path = root.join("data").join("locales").join(format!("{code}.json"));
    let raw = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    v.as_object().cloned()
}

impl LocaleEngine {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            cache: Mutex::new(HashMap::new()),
        }
    }

    fn load_uncached(&self, locale: &str) -> (Map<String, Value>, bool) {
        let mut merged = builtin_en();
        let mut fallback = true;
        if valid_locale_code(locale) && locale != DEFAULT_LOCALE {
            if let Some(overlay) = read_locale_file(&self.root, locale) {
                fallback = false;
                for (k, v) in overlay {
                    merged.insert(k, v);
                }
            }
        } else if locale == DEFAULT_LOCALE {
            // en.json may override wording while builtin keys stay as base.
            if let Some(overlay) = read_locale_file(&self.root, DEFAULT_LOCALE) {
                for (k, v) in overlay {
                    merged.insert(k, v);
                }
            }
            fallback = false;
        }
        (merged, fallback)
    }

    pub fn get(&self, locale: &str) -> (Value, bool) {
        let code = if valid_locale_code(locale) { locale } else { DEFAULT_LOCALE };
        let mut cache = self.cache.lock();
        if let Some(m) = cache.get(code) {
            return (Value::Object(m.clone()), code == DEFAULT_LOCALE);
        }
        let (merged, fallback) = self.load_uncached(code);
        cache.insert(code.to_string(), merged.clone());
        (Value::Object(merged), fallback)
    }

    pub fn put(&self, locale: &str, messages: Value) -> Result<Value, String> {
        if !valid_locale_code(locale) {
            return Err(format!("invalid locale code: {locale:?}"));
        }
        let obj = messages
            .as_object()
            .ok_or_else(|| "locale pack must be a JSON object of key -> string".to_string())?;
        let dir = self.root.join("data").join("locales");
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create locales dir: {e}"))?;
        let body = serde_json::to_string_pretty(&Value::Object(obj.clone()))
            .map_err(|e| e.to_string())?;
        let path = dir.join(format!("{locale}.json"));
        write_atomic_bytes(&path, body.as_bytes()).map_err(|e| format!("locale save failed: {e}"))?;
        self.invalidate(locale);
        let (merged, fallback) = self.get(locale);
        Ok(json!({
            "locale": locale,
            "cached": true,
            "fallback": fallback,
            "count": merged.as_object().map(|m| m.len()).unwrap_or(0),
            "messages": merged,
        }))
    }

    pub fn available(&self) -> Vec<String> {
        let mut out = vec![DEFAULT_LOCALE.to_string()];
        let dir = self.root.join("data").join("locales");
        if let Ok(entries) = fs::read_dir(&dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) == Some("json") {
                    if let Some(stem) = p.file_stem().and_then(|x| x.to_str()) {
                        if valid_locale_code(stem) && !out.iter().any(|c| c == stem) {
                            out.push(stem.to_string());
                        }
                    }
                }
            }
        }
        out.sort();
        out
    }

    pub fn invalidate(&self, locale: &str) {
        self.cache.lock().remove(locale);
    }
}

#[tauri::command]
pub fn ipc_locale_get(engine: State<'_, Arc<LocaleEngine>>, locale: String) -> Value {
    let (messages, fallback) = engine.get(&locale);
    json!({
        "locale": if valid_locale_code(&locale) { locale } else { DEFAULT_LOCALE.to_string() },
        "fallback": fallback,
        "messages": messages,
    })
}

#[tauri::command]
pub fn ipc_locale_set(
    engine: State<'_, Arc<LocaleEngine>>,
    locale: String,
    messages: Value,
) -> Result<Value, String> {
    engine.put(&locale, messages)
}

#[tauri::command]
pub fn ipc_locale_list(engine: State<'_, Arc<LocaleEngine>>) -> Vec<String> {
    engine.available()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omni-locale-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builtin_english_fallback_and_overlay() {
        let root = temp_root("fallback");
        let eng = LocaleEngine::new(root.clone());
        let (v, fallback) = eng.get("zz");
        assert!(fallback);
        assert_eq!(v["queue.openFolder"], "Open Folder");

        let put = eng
            .put("hi", json!({"queue.openFolder": "फ़ोल्डर खोलें"}))
            .unwrap();
        assert_eq!(put["cached"], true);
        let (v2, fb2) = eng.get("hi");
        assert!(!fb2);
        assert_eq!(v2["queue.openFolder"], "फ़ोल्डर खोलें");
        // missing keys still come from the built-in English layer
        assert_eq!(v2["queue.retry"], "Retry");
        assert!(eng.available().contains(&"hi".to_string()));
        assert!(eng.available().contains(&"en".to_string()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_traversal_and_non_object_packs() {
        let root = temp_root("reject");
        let eng = LocaleEngine::new(root.clone());
        assert!(eng.put("../evil", json!({"a": "b"})).is_err());
        assert!(eng.put("en/x", json!({})).is_err());
        assert!(eng.put("xx", json!("not an object")).is_err());
        assert!(eng.put("valid-code_1", json!({"k": "v"})).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_serves_second_read_without_file() {
        let root = temp_root("cache");
        let eng = LocaleEngine::new(root.clone());
        eng.put("fr", json!({"queue.pause": "Pause"})).unwrap();
        fs::remove_file(root.join("data").join("locales").join("fr.json")).unwrap();
        let (v, fb) = eng.get("fr");
        assert!(!fb);
        assert_eq!(v["queue.pause"], "Pause");
        eng.invalidate("fr");
        let (_, fb2) = eng.get("fr");
        assert!(fb2);
        let _ = fs::remove_dir_all(&root);
    }
}
