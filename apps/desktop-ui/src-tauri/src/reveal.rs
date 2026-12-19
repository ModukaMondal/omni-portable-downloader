// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// reveal.rs - "Open Folder" / reveal-in-file-manager for Windows and Linux.
//
// Windows: explorer.exe /select,"<path>" (selects the exact file in Explorer).
// Linux:   tries the freedesktop FileManager1 DBus interface (works across
//          GNOME Files, Dolphin, Nemo, Caja, Thunar, PCManFM, COSMIC Files and
//          forks that implement the spec), then per-manager --select flags
//          (nautilus / dolphin / thunar), then xdg-open on the parent folder.
// Every candidate is probed against PATH and tried in order; the first one
// that exits 0 wins. The result is reported back so the UI can surface the
// exact fallback that was used instead of silently doing nothing.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Serialize;
use tauri::State;

use crate::config::PortaConfigState;
use crate::paths::normalize_path;

#[derive(Debug, Clone, Serialize)]
pub struct RevealResult {
    pub path: String,
    pub ok: bool,
    pub method: String,
    pub message: String,
}

/// Percent-encode a filesystem path into a file:// URI for DBus ShowItems.
/// Linux desktop reveal path plus cross-host unit tests.
#[cfg(any(target_os = "linux", test))]
pub fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !raw.starts_with('/') {
        out.push('/');
    }
    for b in raw.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Resolve a program name against PATH (plus explicit path check).
pub fn resolve_program(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() || name.contains('/') || name.contains('\\') {
        return if p.is_file() { Some(p.to_path_buf()) } else { None };
    }
    let path_env = std::env::var("PATH").ok()?;
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path_env.split(sep) {
        if dir.trim().is_empty() {
            continue;
        }
        let cand = Path::new(dir).join(name);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            let exe = Path::new(dir).join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// Ordered reveal candidates (program, args) for Linux. Pure so the ordering
/// and argument shapes are unit-testable without a desktop session.
#[cfg(any(target_os = "linux", test))]
pub fn linux_candidates(path: &Path, is_dir: bool) -> Vec<(String, Vec<String>)> {
    let uri = file_uri(path);
    let parent = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut out: Vec<(String, Vec<String>)> = Vec::new();

    if !is_dir {
        // 1. freedesktop FileManager1 (nautilus, dolphin, nemo, caja, ...).
        out.push((
            "dbus-send".into(),
            vec![
                "--session".into(),
                "--dest=org.freedesktop.FileManager1".into(),
                "--type=method_call".into(),
                "/org/freedesktop/FileManager1".into(),
                "org.freedesktop.FileManager1.ShowItems".into(),
                format!("array:string:{uri}"),
                "string:".into(),
            ],
        ));
        out.push((
            "gdbus".into(),
            vec![
                "call".into(),
                "--session".into(),
                "--dest".into(),
                "org.freedesktop.FileManager1".into(),
                "--object-path".into(),
                "/org/freedesktop/FileManager1".into(),
                "--method".into(),
                "org.freedesktop.FileManager1.ShowItems".into(),
                format!("['{uri}']"),
                "''".into(),
            ],
        ));
        // 2. Manager-specific --select flags.
        for fm in ["nautilus", "dolphin", "thunar", "nemo"] {
            out.push((
                fm.into(),
                vec!["--select".into(), path.to_string_lossy().into_owned()],
            ));
        }
    }
    // 3. Last resort: open the containing folder (or the directory itself).
    let open_target = if is_dir {
        path.to_path_buf()
    } else {
        parent
    };
    out.push((
        "xdg-open".into(),
        vec![open_target.to_string_lossy().into_owned()],
    ));
    out
}

/// Normalise the target and check it exists. Directories are opened directly;
/// files are selected inside their parent folder.
pub fn validate_reveal_target(raw: &str) -> Result<(PathBuf, bool), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("no path given to reveal".into());
    }
    let p = normalize_path(Path::new(trimmed));
    let meta = std::fs::metadata(&p).map_err(|_| {
        format!(
            "file or folder no longer exists at {} (it may have been moved or deleted)",
            p.display()
        )
    })?;
    Ok((p, meta.is_dir()))
}

/// Windows explorer argument: `/select,"C:\path\file.ext"`.
pub fn windows_select_arg(path: &Path) -> String {
    format!("/select,\"{}\"", path.to_string_lossy())
}

#[cfg(windows)]
fn try_windows_explorer(path: &Path, is_dir: bool) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("explorer.exe");
    // raw_arg keeps our exact quoting: explorer.exe /select,"<path>".
    if is_dir {
        cmd.raw_arg(format!("\"{}\"", path.to_string_lossy()));
    } else {
        cmd.raw_arg(windows_select_arg(path));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("failed to start explorer.exe: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(if is_dir {
                        "explorer.exe (open folder)".into()
                    } else {
                        "explorer.exe /select".into()
                    });
                }
                return Err(format!("explorer.exe exited with {status}"));
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    // explorer.exe frequently stays alive; a live spawn is success.
                    return Ok("explorer.exe /select".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(e) => return Err(format!("explorer.exe wait failed: {e}")),
        }
    }
}

#[cfg(target_os = "linux")]
fn run_linux_candidates(path: &Path, is_dir: bool) -> Result<String, String> {
    let mut tried = Vec::new();
    for (program, args) in linux_candidates(path, is_dir) {
        let Some(resolved) = resolve_program(&program) else {
            tried.push(format!("{program} (not on PATH)"));
            continue;
        };
        let mut cmd = std::process::Command::new(&resolved);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        crate::hide_console(&mut cmd);
        match cmd.status() {
            Ok(s) if s.success() => {
                let how = if args.first().map(|a| a == "--select").unwrap_or(false) {
                    format!("{program} --select")
                } else if program == "xdg-open" {
                    "xdg-open parent folder".to_string()
                } else {
                    format!("{program} FileManager1.ShowItems")
                };
                return Ok(how);
            }
            Ok(s) => tried.push(format!("{program} exited {}", s.code().unwrap_or(-1))),
            Err(e) => tried.push(format!("{program}: {e}")),
        }
    }
    Err(format!(
        "could not reveal file with any available file manager ({})",
        tried.join("; ")
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run_other_candidates(path: &Path, is_dir: bool) -> Result<String, String> {
    let target = if is_dir {
        path.to_path_buf()
    } else {
        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.to_path_buf())
    };
    let mut cmd = std::process::Command::new("open");
    cmd.arg(&target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match cmd.status() {
        Ok(s) if s.success() => Ok("open parent folder".into()),
        Ok(s) => Err(format!("open exited with {s}")),
        Err(e) => Err(format!("failed to launch open: {e}")),
    }
}

/// Core reveal implementation shared by IPC + tests.
pub fn reveal_path(raw: &str) -> Result<RevealResult, String> {
    let (path, is_dir) = validate_reveal_target(raw)?;
    #[cfg(windows)]
    let method = try_windows_explorer(&path, is_dir)?;
    #[cfg(target_os = "linux")]
    let method = run_linux_candidates(&path, is_dir)?;
    #[cfg(not(any(windows, target_os = "linux")))]
    let method = run_other_candidates(&path, is_dir)?;
    Ok(RevealResult {
        path: path.to_string_lossy().into_owned(),
        ok: true,
        method: method.clone(),
        message: if is_dir {
            format!("opened folder via {method}")
        } else {
            format!("selected file via {method}")
        },
    })
}

#[tauri::command]
pub fn ipc_reveal_path(state: State<'_, PortaConfigState>, path: String) -> Result<RevealResult, String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("no path given to reveal".into());
    }
    let candidate = Path::new(raw);
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        normalize_path(&state.root.join(candidate))
    };
    reveal_path(&full.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_percent_encodes_spaces_and_unicode() {
        assert_eq!(file_uri(Path::new("/home/me/My Clip.mp4")), "file:///home/me/My%20Clip.mp4");
        assert_eq!(file_uri(Path::new("/tmp/a#b?c")), "file:///tmp/a%23b%3Fc");
    }

    #[test]
    fn linux_candidates_end_with_xdg_open_parent() {
        let clip = Path::new("/mnt/storage/Videos/clip.mp4");
        let c = linux_candidates(clip, false);
        assert_eq!(c[0].0, "dbus-send");
        assert!(c.iter().any(|(p, a)| p == "nautilus" && a.first().map(|s| s == "--select").unwrap_or(false)));
        assert!(c.iter().any(|(p, a)| p == "dolphin" && a[0] == "--select"));
        let (last_p, last_a) = c.last().unwrap();
        assert_eq!(last_p, "xdg-open");
        assert_eq!(last_a[0], "/mnt/storage/Videos");
        // directories skip selection entirely
        let d = linux_candidates(Path::new("/home/me/Downloads"), true);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].0, "xdg-open");
    }

    #[test]
    fn windows_select_argument_quotes_path() {
        assert_eq!(
            windows_select_arg(Path::new(r"C:\Users\me\Videos\clip.mp4")),
            "/select,\"C:\\Users\\me\\Videos\\clip.mp4\""
        );
    }

    #[test]
    fn validate_rejects_missing_and_empty() {
        assert!(validate_reveal_target("   ").is_err());
        let missing = std::env::temp_dir().join(format!("omni-reveal-missing-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let err = validate_reveal_target(&missing.to_string_lossy()).unwrap_err();
        assert!(err.contains("no longer exists"));
        let dir = std::env::temp_dir();
        let (p, is_dir) = validate_reveal_target(&dir.to_string_lossy()).unwrap();
        assert_eq!(p, normalize_path(&dir));
        assert!(is_dir);
    }
}
