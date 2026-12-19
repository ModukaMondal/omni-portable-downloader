// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// paths.rs - portable path resolution, same-volume staging, atomic finalize
// and the native folder picker.
//
// Every download (HTTP, media, torrent) resolves its destination through
// `resolve_download_dir`, so the `download_directory` setting is honoured
// everywhere instead of three modules hard-coding data/downloads. A custom
// absolute directory (another drive or mount) is accepted; staging is placed
// on the same volume/mount as the destination when possible so the final
// placement is an atomic rename rather than a cross-device copy.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::config::{atomic_write_json, PortaConfig, PortaConfigState};

/// Lexically normalize a path (resolve `.` and `..` without touching disk).
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

/// Resolve the configured download directory.
///
/// Relative values (including the default `./data/downloads`) are rooted at
/// the portable root. Absolute values are honoured as-is so a user can point
/// at `D:\Media` or `/mnt/storage/Videos`.
pub fn resolve_download_dir(root: &Path, cfg: &PortaConfig) -> PathBuf {
    let raw = cfg.download_directory.trim();
    let raw = if raw.is_empty() { "./data/downloads" } else { raw };
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    normalize_path(&joined)
}

pub fn resolve_download_dir_state(state: &PortaConfigState) -> PathBuf {
    let cfg = state.cfg.lock().unwrap().clone();
    resolve_download_dir(&state.root, &cfg)
}

/// Create the directory and prove it is writable before a job starts.
pub fn ensure_download_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create download directory {}: {e}", dir.display()))?;
    let probe = dir.join(format!(".omni-write-{}.tmp", std::process::id()));
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(format!("download directory is not writable ({}): {e}", dir.display())),
    }
}

/// Nearest existing ancestor, used to inspect a path before it exists.
fn existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    loop {
        if cur.exists() {
            return cur;
        }
        if !cur.pop() {
            return PathBuf::from(std::path::MAIN_SEPARATOR_STR);
        }
    }
}

#[cfg(windows)]
fn mount_key(path: &Path) -> String {
    let p = existing_ancestor(path);
    let s = p.to_string_lossy();
    if s.starts_with("\\\\") {
        // UNC: \\server\share is the volume boundary.
        let mut parts = s.trim_start_matches("\\\\").split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        return format!("unc:\\\\{server}\\{share}").to_ascii_lowercase();
    }
    s.chars().take(2).collect::<String>().to_ascii_uppercase()
}

#[cfg(unix)]
fn mount_key(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    let p = existing_ancestor(path);
    match fs::metadata(&p) {
        Ok(m) => format!("dev:{}", m.dev()),
        Err(_) => format!("path:{}", p.display()),
    }
}

#[cfg(not(any(windows, unix)))]
fn mount_key(path: &Path) -> String {
    existing_ancestor(path).to_string_lossy().to_string()
}

pub fn same_mount(a: &Path, b: &Path) -> bool {
    mount_key(a) == mount_key(b)
}

/// Staging root for a job.
///
/// Preferred layout is `<destination>/.omni-staging/<job>`: same directory
/// tree, same volume, and hidden from normal browsing. When the destination
/// is on another drive/mount we still stage there if it is writable; the
/// fallback is `data/tmp/omni-staging/<job>`. The returned bool reports
/// whether the staging directory shares the destination's mount, which the
/// journal records so a resume after reboot knows an atomic rename is safe.
pub fn staging_dir(root: &Path, target_dir: &Path, job_id: &str) -> (PathBuf, bool) {
    let job = sanitize_component(job_id);
    let _ = fs::create_dir_all(target_dir);
    let preferred = target_dir.join(".omni-staging").join(&job);
    if fs::create_dir_all(&preferred).is_ok() {
        let same = same_mount(target_dir, &preferred);
        return (preferred, same);
    }
    let fallback = root.join("data").join("tmp").join("omni-staging").join(&job);
    let _ = fs::create_dir_all(&fallback);
    let same = same_mount(target_dir, &fallback);
    (fallback, same)
}

pub fn sanitize_component(value: &str) -> String {
    let s: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    let trimmed = s.trim_matches('.').to_string();
    if trimmed.is_empty() {
        "job".into()
    } else {
        trimmed
    }
}

/// Pick a free `name`, `name (2)`, ... inside `dir` without creating it.
pub fn unique_destination(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("download");
    let ext = p.extension().and_then(|s| s.to_str()).filter(|e| !e.is_empty());
    for n in 1..10_000u32 {
        let candidate_name = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let cand = dir.join(&candidate_name);
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem}-{}.bin", std::process::id()))
}

/// Move a fully written staging file to its final destination.
///
/// Same-volume: atomic rename. Cross-volume: copy to a hidden temporary name
/// beside the destination, fsync, then rename; the source is removed only
/// after the destination is durable.
pub fn atomic_finalize(src: &Path, dest_dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("cannot create destination directory {}: {e}", dest_dir.display()))?;
    let dest = unique_destination(dest_dir, file_name);
    match fs::rename(src, &dest) {
        Ok(()) => return Ok(dest),
        Err(first) => {
            let tmp = dest.with_file_name(format!(
                ".{}.omni-copy-{}.tmp",
                dest.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                std::process::id()
            ));
            let _ = fs::remove_file(&tmp);
            fs::copy(src, &tmp).map_err(|e| {
                format!(
                    "cannot finalize download ({} -> {}): {first}; copy failed: {e}",
                    src.display(),
                    dest.display()
                )
            })?;
            {
                let f = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&tmp)
                    .map_err(|e| format!("cannot reopen copied file: {e}"))?;
                f.sync_all().map_err(|e| format!("cannot fsync copied file: {e}"))?;
            }
            fs::rename(&tmp, &dest).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("cannot rename copied file into place: {e}")
            })?;
            let _ = fs::remove_file(src);
            Ok(dest)
        }
    }
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            if path.exists() {
                let _ = fs::remove_file(path);
                fs::rename(&tmp, path)?;
                Ok(())
            } else {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PathsInfo {
    pub portable_root: String,
    pub configured: String,
    pub resolved: String,
    pub default_dir: String,
    pub external: bool,
    pub exists: bool,
    pub writable: bool,
    pub same_mount_as_root: bool,
    pub platform: String,
    pub staging_hint: String,
}

#[tauri::command]
pub fn ipc_paths_info(state: State<'_, PortaConfigState>) -> PathsInfo {
    let cfg = state.cfg.lock().unwrap().clone();
    let resolved = resolve_download_dir(&state.root, &cfg);
    let default_dir = state.root.join("data").join("downloads");
    let external = Path::new(cfg.download_directory.trim()).is_absolute();
    let exists = resolved.is_dir();
    let writable = if exists {
        let probe = resolved.join(format!(".omni-write-{}.tmp", std::process::id()));
        match fs::write(&probe, b"ok") {
            Ok(()) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    } else {
        false
    };
    let same = same_mount(&resolved, &state.root);
    PathsInfo {
        portable_root: state.root.to_string_lossy().into_owned(),
        configured: cfg.download_directory.clone(),
        resolved: resolved.to_string_lossy().into_owned(),
        default_dir: default_dir.to_string_lossy().into_owned(),
        external,
        exists,
        writable,
        same_mount_as_root: same,
        platform: std::env::consts::OS.to_string(),
        staging_hint: if same {
            "staging beside the destination (atomic rename)".into()
        } else {
            "staging under data/tmp (cross-volume finalize copies safely)".into()
        },
    }
}

#[tauri::command]
pub fn ipc_reset_download_dir(state: State<'_, PortaConfigState>) -> Result<serde_json::Value, String> {
    let mut cfg = state.cfg.lock().unwrap();
    cfg.download_directory = "./data/downloads".into();
    atomic_write_json(&state.root.join("config.json"), &*cfg)
        .map_err(|e| format!("config save failed: {e}"))?;
    serde_json::to_value(&*cfg).map_err(|e| e.to_string())
}

/// Native folder picker. Uses the dialog plugin from the Rust side so the
/// frontend needs no extra JS package and the selected absolute path can be
/// validated before it is written to config.json.
#[tauri::command]
pub async fn ipc_pick_folder(
    app: AppHandle,
    title: Option<String>,
    initial: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let app2 = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut builder = app2.dialog().file();
        builder = builder.set_title(title.unwrap_or_else(|| "Select download folder".into()));
        if let Some(initial) = initial {
            if !initial.trim().is_empty() {
                builder = builder.set_directory(initial);
            }
        }
        builder
            .blocking_pick_folder()
            .map(|p| p.into_path().map(|pb| pb.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| format!("folder picker failed: {e}"))?;
    match result {
        Some(Ok(path)) => Ok(Some(path)),
        Some(Err(e)) => Err(format!("folder picker returned an unusable path: {e}")),
        None => Ok(None),
    }
}

/// Make sure the managed portable tree contains every directory the new
/// features write to. Called from setup and safe to call repeatedly.
pub fn ensure_extra_dirs(root: &Path) -> std::io::Result<()> {
    for sub in [
        "data/journal",
        "data/quarantine",
        "data/profiles",
        "data/locales",
        "data/manifests",
        "data/diagnostics",
        "data/tmp/omni-staging",
    ] {
        fs::create_dir_all(root.join(sub))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PortaConfig;

    #[test]
    fn resolves_relative_and_absolute_download_dirs() {
        let root = std::env::temp_dir().join(format!("omni-paths-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut cfg = PortaConfig::default();
        assert_eq!(
            resolve_download_dir(&root, &cfg),
            normalize_path(&root.join("data").join("downloads"))
        );
        cfg.download_directory = "media/videos".into();
        assert_eq!(
            resolve_download_dir(&root, &cfg),
            normalize_path(&root.join("media").join("videos"))
        );
        let abs = std::env::temp_dir().join("omni-abs-downloads");
        cfg.download_directory = abs.to_string_lossy().into_owned();
        assert_eq!(resolve_download_dir(&root, &cfg), normalize_path(&abs));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sanitizes_job_components_for_staging() {
        assert_eq!(sanitize_component("job/../../x"), "job_.._.._x");
        assert!(!sanitize_component("job/../../x").contains('/'));
        assert_eq!(sanitize_component(""), "job");
        assert_eq!(sanitize_component(".."), "job");
        assert_eq!(sanitize_component("abc-123_ok"), "abc-123_ok");
    }

    #[test]
    fn unique_destination_and_atomic_finalize() {
        let root = std::env::temp_dir().join(format!("omni-paths-final-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join("staging");
        let dest = root.join("dest");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("clip.mp4"), b"old").unwrap();
        let src = staging.join("clip.mp4");
        fs::write(&src, b"new-bytes").unwrap();
        let got = atomic_finalize(&src, &dest, "clip.mp4").unwrap();
        assert_eq!(got.file_name().unwrap().to_string_lossy(), "clip (1).mp4");
        assert_eq!(fs::read(&got).unwrap(), b"new-bytes");
        assert!(!src.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_is_created_next_to_destination() {
        let root = std::env::temp_dir().join(format!("omni-paths-stage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dest = root.join("downloads");
        fs::create_dir_all(&dest).unwrap();
        let (stage, same) = staging_dir(&root, &dest, "job-1");
        assert!(stage.starts_with(&dest));
        assert!(stage.is_dir());
        assert!(same);
        let _ = fs::remove_dir_all(&root);
    }
}
