// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// profiles.rs - config profiles and JSON/YAML manifests.
//
// Built-in profiles: low_data, max_quality, seeding. Custom profiles are JSON
// or YAML files under ./data/profiles/. A manifest is either a config patch
// object directly, or `{ "name": ..., "patch": { ... } }`. Importing/applying
// a profile goes through config::apply_config_patch so every value is
// sanitized and flushed atomically, exactly like the Settings panel.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use crate::config::{apply_config_patch, atomic_write_json, PortaConfigState};
use crate::http_dl::sha256_of_file;
use crate::paths::{sanitize_component, write_atomic_bytes};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub name: String,
    pub title: String,
    pub description: String,
    pub builtin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<Value>,
}

pub fn builtin_patch(name: &str) -> Option<Value> {
    match name {
        "low_data" => Some(json!({
            "engine": { "speed_limit_kbps": 512, "max_concurrent_jobs": 1, "default_priority": "low" },
            "video": { "resolution": "480" },
            "audio": { "bitrate": "96" },
            "duplicate_warning": true
        })),
        "max_quality" => Some(json!({
            "engine": { "speed_limit_kbps": 0, "max_concurrent_jobs": 4, "http_chunks_per_file": 16, "default_priority": "high" },
            "video": { "container": "mkv", "resolution": "2160", "prefer_60fps": true },
            "audio": { "format": "flac", "bitrate": "320" },
            "duplicate_warning": true
        })),
        "seeding" => Some(json!({
            "engine": { "torrent_enable_dht": true, "max_concurrent_jobs": 6, "speed_limit_kbps": 0, "default_priority": "normal" },
            "sleep_module": { "trigger": "manual" },
            "duplicate_warning": true
        })),
        _ => None,
    }
}

pub fn builtin_profiles() -> Vec<ProfileSummary> {
    vec![
        ProfileSummary {
            name: "low_data".into(),
            title: "Low-Data".into(),
            description: "480p, 96 kbps audio, one job at a time, 512 KB/s global cap.".into(),
            builtin: true,
            path: None,
            patch: builtin_patch("low_data"),
        },
        ProfileSummary {
            name: "max_quality".into(),
            title: "Max-Quality".into(),
            description: "Up to 2160p in MKV, FLAC audio, 4 concurrent jobs, 16 HTTP chunks, no speed cap.".into(),
            builtin: true,
            path: None,
            patch: builtin_patch("max_quality"),
        },
        ProfileSummary {
            name: "seeding".into(),
            title: "Seeding".into(),
            description: "DHT enabled, 6 concurrent jobs, sleep module manual so idle never powers off while seeding.".into(),
            builtin: true,
            path: None,
            patch: builtin_patch("seeding"),
        },
    ]
}

/// Parse a manifest as JSON first, then YAML. Must resolve to an object.
pub fn parse_manifest(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("manifest is empty".into());
    }
    let parsed: Value = match serde_json::from_str::<Value>(trimmed) {
        Ok(v) => v,
        Err(_) => serde_yaml::from_str::<Value>(trimmed)
            .map_err(|e| format!("manifest is neither valid JSON nor valid YAML: {e}"))?,
    };
    if parsed.as_object().is_none() {
        return Err("manifest must be a JSON/YAML object".into());
    }
    Ok(parsed)
}

/// Extract the patch from a manifest: `{ "patch": {...} }` or the whole doc
/// minus metadata keys.
pub fn manifest_patch(manifest: &Value) -> Result<Value, String> {
    let obj = manifest
        .as_object()
        .ok_or_else(|| "manifest must be an object".to_string())?;
    if let Some(p) = obj.get("patch") {
        if !p.is_object() {
            return Err("manifest.patch must be an object".into());
        }
        return Ok(p.clone());
    }
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        if matches!(k.as_str(), "$schema" | "name" | "title" | "description" | "version") {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    if out.is_empty() {
        return Err("manifest contains no config fields".into());
    }
    Ok(Value::Object(out))
}

pub fn serialize_manifest(value: &Value, format: &str) -> Result<String, String> {
    if matches!(format.trim().to_ascii_lowercase().as_str(), "yaml" | "yml") {
        serde_yaml::to_string(value).map_err(|e| format!("yaml serialize failed: {e}"))
    } else {
        serde_json::to_string_pretty(value).map_err(|e| format!("json serialize failed: {e}"))
    }
}

fn profile_dir(root: &Path) -> PathBuf {
    root.join("data").join("profiles")
}

fn manifest_dir(root: &Path) -> PathBuf {
    root.join("data").join("manifests")
}

pub fn list_profiles(root: &Path) -> Vec<ProfileSummary> {
    let mut out = builtin_profiles();
    let dir = profile_dir(root);
    if let Ok(entries) = fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
            if !matches!(ext, "json" | "yaml" | "yml") {
                continue;
            }
            let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if name.is_empty() || out.iter().any(|b| b.name == name) {
                continue;
            }
            match fs::read_to_string(&p).ok().and_then(|t| parse_manifest(&t).ok()) {
                Some(m) => {
                    let title = m
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&name)
                        .to_string();
                    let description = m
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("custom manifest profile")
                        .to_string();
                    out.push(ProfileSummary {
                        name,
                        title,
                        description,
                        builtin: false,
                        path: Some(p.to_string_lossy().into_owned()),
                        patch: m.get("patch").cloned().or(Some(m)),
                    });
                }
                None => {
                    out.push(ProfileSummary {
                        name,
                        title: "unreadable manifest".into(),
                        description: "file is not valid JSON/YAML".into(),
                        builtin: false,
                        path: Some(p.to_string_lossy().into_owned()),
                        patch: None,
                    });
                }
            }
        }
    }
    out
}

pub fn resolve_profile_patch(root: &Path, name: &str) -> Result<Value, String> {
    if let Some(p) = builtin_patch(name) {
        return Ok(p);
    }
    let dir = profile_dir(root);
    for ext in ["json", "yaml", "yml"] {
        let cand = dir.join(format!("{}.{}", sanitize_component(name), ext));
        if let Ok(text) = fs::read_to_string(&cand) {
            return manifest_patch(&parse_manifest(&text)?);
        }
    }
    Err(format!(
        "unknown profile: {name} (built-ins: low_data, max_quality, seeding; or place JSON/YAML in data/profiles/)"
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileExport {
    pub path: String,
    pub format: String,
    pub sha256: String,
    pub bytes: u64,
}

pub fn export_profile(
    root: &Path,
    name: &str,
    format: &str,
    snapshot: Option<Value>,
) -> Result<ProfileExport, String> {
    let fmt = if matches!(format.trim().to_ascii_lowercase().as_str(), "yaml" | "yml") {
        "yaml"
    } else {
        "json"
    };
    let patch = match snapshot {
        Some(v) => v,
        None => resolve_profile_patch(root, name)?,
    };
    let doc = json!({
        "name": name,
        "title": name,
        "version": 1,
        "exported_at": crate::journal::unix_now(),
        "patch": patch
    });
    let body = serialize_manifest(&doc, fmt)?;
    let dir = manifest_dir(root);
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create manifests dir: {e}"))?;
    let file = dir.join(format!("{}.{}", sanitize_component(name), fmt));
    write_atomic_bytes(&file, body.as_bytes()).map_err(|e| format!("manifest write failed: {e}"))?;
    Ok(ProfileExport {
        path: file.to_string_lossy().into_owned(),
        format: fmt.to_string(),
        sha256: sha256_of_file(&file)?,
        bytes: body.len() as u64,
    })
}

#[tauri::command]
pub fn ipc_profiles_list(state: State<'_, PortaConfigState>) -> Vec<ProfileSummary> {
    list_profiles(&state.root)
}

#[tauri::command]
pub fn ipc_profile_apply(
    state: State<'_, PortaConfigState>,
    name: String,
    patch: Option<Value>,
) -> Result<Value, String> {
    let clean = name.trim();
    if clean.is_empty() || clean.len() > 48 {
        return Err("profile name must be 1..48 characters".into());
    }
    let body = match patch {
        Some(p) => p,
        None => resolve_profile_patch(&state.root, clean)?,
    };
    if !body.is_object() {
        return Err("profile patch must be a JSON object".into());
    }
    let mut merged = body;
    if let Some(obj) = merged.as_object_mut() {
        obj.insert("active_profile".into(), Value::String(clean.to_string()));
    }
    apply_config_patch(&state, merged)
}

#[tauri::command]
pub fn ipc_profile_import(
    state: State<'_, PortaConfigState>,
    content: String,
    name: Option<String>,
    save: Option<bool>,
) -> Result<Value, String> {
    let manifest = parse_manifest(&content)?;
    let patch = manifest_patch(&manifest)?;
    let profile_name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| manifest.get("name").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| "imported".into());
    if profile_name.len() > 48 {
        return Err("profile name must be <= 48 characters".into());
    }
    if save.unwrap_or(true) {
        let dir = profile_dir(&state.root);
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create profiles dir: {e}"))?;
        let doc = json!({
            "name": profile_name,
            "title": manifest.get("title").and_then(|v| v.as_str()).unwrap_or(&profile_name),
            "description": manifest.get("description").and_then(|v| v.as_str()).unwrap_or("imported manifest"),
            "patch": patch
        });
        let path = dir.join(format!("{}.json", sanitize_component(&profile_name)));
        atomic_write_json(&path, &doc).map_err(|e| format!("profile save failed: {e}"))?;
    }
    let mut with_active = patch;
    if let Some(obj) = with_active.as_object_mut() {
        obj.insert("active_profile".into(), Value::String(profile_name));
    }
    apply_config_patch(&state, with_active)
}

#[tauri::command]
pub fn ipc_profile_export(
    state: State<'_, PortaConfigState>,
    name: Option<String>,
    format: Option<String>,
    current_config: Option<bool>,
) -> Result<ProfileExport, String> {
    let fmt = format.unwrap_or_else(|| "json".into());
    if current_config.unwrap_or(false) {
        let cfg_val = serde_json::to_value(&*state.cfg.lock().unwrap()).map_err(|e| e.to_string())?;
        return export_profile(&state.root, name.as_deref().unwrap_or("current"), &fmt, Some(cfg_val));
    }
    let profile = name.unwrap_or_else(|| state.cfg.lock().unwrap().active_profile.clone());
    export_profile(&state.root, &profile, &fmt, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("omni-profiles-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builtin_profiles_cover_three_presets() {
        let names: Vec<String> = builtin_profiles().into_iter().map(|p| p.name).collect();
        assert_eq!(names, vec!["low_data", "max_quality", "seeding"]);
        assert_eq!(builtin_patch("low_data").unwrap()["engine"]["speed_limit_kbps"], 512);
        assert_eq!(builtin_patch("max_quality").unwrap()["video"]["resolution"], "2160");
        assert!(builtin_patch("nope").is_none());
    }

    #[test]
    fn manifest_parses_json_and_yaml() {
        let j = parse_manifest(r#"{"name":"x","patch":{"engine":{"speed_limit_kbps":100}}}"#).unwrap();
        assert_eq!(manifest_patch(&j).unwrap()["engine"]["speed_limit_kbps"], 100);
        let y = parse_manifest("name: y\npatch:\n  video:\n    container: mkv\n").unwrap();
        let p = manifest_patch(&y).unwrap();
        assert_eq!(p["video"]["container"], "mkv");
        // whole-doc manifest minus metadata keys
        let doc = parse_manifest("video:\n  resolution: \"720\"\n").unwrap();
        assert_eq!(manifest_patch(&doc).unwrap()["video"]["resolution"], "720");
        assert!(parse_manifest("").is_err());
        assert!(parse_manifest("[1,2,3]").is_err());
        let meta_only = parse_manifest("name: only-meta").unwrap();
        assert!(manifest_patch(&meta_only).is_err());
    }

    #[test]
    fn export_and_import_round_trip_yaml_and_json() {
        let root = temp_root("export");
        let exp = export_profile(&root, "low_data", "yaml", None).unwrap();
        assert!(exp.path.ends_with("low_data.yaml"));
        let text = fs::read_to_string(&exp.path).unwrap();
        let parsed = parse_manifest(&text).unwrap();
        assert_eq!(manifest_patch(&parsed).unwrap()["engine"]["max_concurrent_jobs"], 1);
        let expj = export_profile(&root, "seeding", "json", None).unwrap();
        assert!(expj.path.ends_with("seeding.json"));
        assert_eq!(expj.sha256, sha256_of_file(Path::new(&expj.path)).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_profile_updates_config_and_active_profile() {
        let root = temp_root("apply");
        let state = PortaConfigState::load(&root).unwrap();
        let out = apply_config_patch(
            &state,
            {
                let mut p = builtin_patch("low_data").unwrap();
                p.as_object_mut().unwrap().insert("active_profile".into(), json!("low_data"));
                p
            },
        )
        .unwrap();
        assert_eq!(out["engine"]["speed_limit_kbps"], 512);
        assert_eq!(out["video"]["resolution"], "480");
        assert_eq!(out["active_profile"], "low_data");
        let reloaded = PortaConfigState::load(&root).unwrap();
        assert_eq!(reloaded.cfg.lock().unwrap().engine.max_concurrent_jobs, 1);
        assert!(resolve_profile_patch(&root, "missing").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
