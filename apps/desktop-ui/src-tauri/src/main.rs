// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// main.rs - Omni Portable Downloader entry point.
// Launches the Tauri v2 window, registers IPC commands, and installs a
// clean_shutdown() hook so no orphan/zombie child processes survive window
// close or application exit. The whole app stays portable: no registry writes,
// no OS scheduled tasks, all state lives next to the executable.

// Always build as a Windows GUI-subsystem binary (release AND debug): the
// app is a windowed Tauri application and must never allocate a console
// window at startup. Rust logs go to data/logs/app.log (see init_logging).
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod config;
mod router;
mod http_dl;
mod torrent;
mod sidecar;
mod paths;
mod journal;
mod governor;
mod reveal;
mod integrity;
mod diagnostics;
mod locale;
mod power;
mod profiles;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use log::{Log, Metadata, Record};
use tauri::{Manager, WindowEvent};

use crate::config::PortaConfigState;
use crate::sidecar::SidecarSupervisor;
use crate::torrent::TorrentRegistry;

/// Hide the console window for console-subsystem children spawned by this
/// GUI app (media_worker.exe, torrent backends, taskkill, ...).
///
/// A Windows GUI-subsystem process has no console for children to inherit,
/// so every `Command::spawn()` of a console exe would allocate a fresh
/// visible black terminal window. `CREATE_NO_WINDOW` (0x08000000) starts
/// the child with no console window at all while keeping its stdin/stdout
/// pipes working, which is what the JSON-RPC media worker relies on.
#[cfg(target_os = "windows")]
pub(crate) fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW)
}

/// Non-Windows platforms have no console-window creation flag to set.
#[cfg(not(target_os = "windows"))]
pub(crate) fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd
}

/// Writes log records to the existing env_logger sink (stderr when a debug
/// console is attached) AND appends them to <portable root>/data/logs/app.log.
/// The GUI subsystem has no visible console, so the file is the durable log.
struct AppLogger {
    inner: env_logger::Logger,
    file: Mutex<Option<std::fs::File>>,
}

impl Log for AppLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.inner.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.inner.log(record);
        if let Ok(mut guard) = self.file.lock() {
            if let Some(f) = guard.as_mut() {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let _ = writeln!(
                    f,
                    "[{secs}] [{}] {}: {}",
                    record.level(),
                    record.target(),
                    record.args()
                );
            }
        }
    }

    fn flush(&self) {
        self.inner.flush();
        if let Ok(mut guard) = self.file.lock() {
            if let Some(f) = guard.as_mut() {
                let _ = f.flush();
            }
        }
    }
}

/// Install the dual logger before anything else logs. Keeps app diagnostics
/// in data/logs/app.log even though the Windows GUI binary has no console.
fn init_logging(root: &std::path::Path) {
    let logs_dir = root.join("data").join("logs");
    let _ = std::fs::create_dir_all(&logs_dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("app.log"))
        .ok();
    let inner = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_secs()
        .build();
    let logger = AppLogger {
        inner,
        file: Mutex::new(file),
    };
    let _ = log::set_boxed_logger(Box::new(logger));
    log::set_max_level(log::LevelFilter::Trace);
}

/// Global shutdown flag flipped by the window-close and exit hooks.
/// Every long-running worker checks this between chunks so that close
/// actually stops work in bounded time instead of waiting for the OS.
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

pub fn flag_shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
}

/// clean_shutdown() - kill every tracked child PID, flush config + queue
/// atomically, stop every active torrent, and let the runtime drain.
/// Idempotent: safe to call from window-close, tray-quit, and SIGINT/SIGTERM.
fn clean_shutdown(app: &tauri::AppHandle, supervisor: Arc<SidecarSupervisor>) {
    if is_shutting_down() {
        return;
    }
    flag_shutdown();
    log::info!("[shutdown] flag set, terminating workers");

    // 1. Tell every sidecar (media_worker, ffmpeg) to exit cleanly.
    supervisor.terminate_all();

    // 2. Stop every active torrent and drop the shared librqbit session.
    if let Some(reg) = app.try_state::<Arc<TorrentRegistry>>() {
        reg.shutdown_all();
    }

    // 3. Flush the config + queue atomically (temp -> rename) and make sure
    //    every in-flight HTTP/media journal is marked paused so a restart can
    //    resume from the recorded offsets.
    if let Some(state) = app.try_state::<PortaConfigState>() {
        let _ = state.flush_atomic();
        let _ = state.flush_queue_atomic();
        let recovered = journal::recover_stale_jobs(&state.root);
        if recovered > 0 {
            log::info!("[shutdown] marked {recovered} in-flight journal(s) paused for resume");
        }
        // 4. Sandboxed temp cleanup: stale staging is removed, paused/queued
        //    staging referenced by a journal is kept for resume.
        let report = diagnostics::cleanup_temp(&state.root);
        if report.freed_bytes > 0 || !report.removed_paths.is_empty() {
            log::info!(
                "[shutdown] temp cleanup removed {} item(s), freed {} bytes",
                report.removed_paths.len(),
                report.freed_bytes
            );
        }
    }

    log::info!("[shutdown] complete");
}

/// On Windows, redirect WebView2's user-data folder into the portable tree
/// so nothing leaks into %LOCALAPPDATA%. Must run before the Tauri builder
/// constructs the window.
fn enforce_portable_env(root: &std::path::Path) {
    let webview_dir = root.join("data").join("webview");
    let _ = std::fs::create_dir_all(&webview_dir);
    let path = webview_dir.to_string_lossy().to_string();
    // SAFETY: setting an env var before the WebView2 backend initializes is
    // safe; we are the only writer and we never read it back unsafely.
    std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &path);
    log::info!("[portable] WEBVIEW2_USER_DATA_FOLDER = {}", path);
}

/// Early portable-root resolver used before Tauri has constructed an
/// AppHandle. Mirrors `config::resolve_portable_root` but without the
/// Tauri dependency.
fn early_portable_root() -> std::path::PathBuf {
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
    std::path::PathBuf::from(".")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Resolve the portable root early: (1) install file logging under
    // data/logs/app.log before anything else logs, (2) wire
    // WEBVIEW2_USER_DATA_FOLDER before any window is created.
    let early_root = early_portable_root();
    init_logging(&early_root);
    log::info!("Omni Portable Downloader 2.0.0 starting (portable mode)");
    enforce_portable_env(&early_root);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            // Resolve the portable root: directory containing the executable
            // in release, or the workspace root in dev.
            let porta_root = config::resolve_portable_root(app.handle());
            log::info!("[portable] root = {}", porta_root.display());
            // Startup self-check: the same resolver ipc_torrent_status and
            // ipc_torrent_add use, logged once so Diagnostics/support logs
            // show which torrent engine the built app actually found.
            match torrent::find_torrent_backend(&porta_root) {
                Some((path, backend)) => {
                    log::info!("[torrent] backend = {backend} ({})", path.display());
                }
                None => log::warn!(
                    "[torrent] no backend found; checked {}\\bin and PATH (torrent jobs will fail with NO_TORRENT_BACKEND)",
                    porta_root.display()
                ),
            }

            // Re-apply env in case the early root differed (dev vs release).
            enforce_portable_env(&porta_root);

            // Make sure the portable data tree exists up-front.
            config::ensure_data_tree(&porta_root)?;
            paths::ensure_extra_dirs(&porta_root)?;

            // Recover crash-interrupted jobs: anything still marked running
            // becomes paused with its journal intact so the UI offers Resume.
            let recovered = journal::recover_stale_jobs(&porta_root);
            if recovered > 0 {
                log::info!("[journal] recovered {recovered} in-flight job(s) as paused");
            }
            // Sandboxed temp cleanup at startup (keeps paused/queued staging).
            let cleaned = diagnostics::cleanup_temp(&porta_root);
            if !cleaned.removed_paths.is_empty() {
                log::info!(
                    "[startup] temp cleanup removed {} stale item(s), freed {} bytes",
                    cleaned.removed_paths.len(),
                    cleaned.freed_bytes
                );
            }

            // Load (or create) the atomic config.json + data/queue.json.
            let cfg = PortaConfigState::load(&porta_root)?;
            app.manage(cfg);

            // Spawn the sidecar supervisor that owns media_worker / ffmpeg.
            let supervisor = Arc::new(SidecarSupervisor::new(porta_root.clone()));
            app.manage(supervisor.clone());

            // Torrent registry shared across torrent IPC commands.
            app.manage(Arc::new(TorrentRegistry::new()));

            // Global engine governor: concurrency slots, priority lanes and
            // speed-limit token buckets shared by every HTTP job.
            app.manage(Arc::new(governor::EngineGovernor::new()));

            // cache_locale_engine: JSON language packs under data/locales/
            // with built-in English fallback.
            app.manage(Arc::new(locale::LocaleEngine::new(porta_root.clone())));

            // Install explicit SIGINT/SIGTERM handler on Unix.
            #[cfg(unix)]
            {
                let app_handle = app.handle().clone();
                let sv = supervisor.clone();
                tokio::spawn(async move {
                    use tokio::signal::unix::{signal, SignalKind};
                    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM");
                    let mut int = signal(SignalKind::interrupt()).expect("install SIGINT");
                    tokio::select! {
                        _ = term.recv() => log::warn!("[signal] SIGTERM"),
                        _ = int.recv() => log::warn!("[signal] SIGINT"),
                    }
                    clean_shutdown(&app_handle, sv);
                    std::process::exit(0);
                });
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                let app = window.app_handle();
                if let Some(sv) = app.try_state::<Arc<SidecarSupervisor>>() {
                    clean_shutdown(app, sv.inner().clone());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            config::ipc_get_config,
            config::ipc_set_config,
            config::ipc_reset_config,
            config::ipc_save_queue_snapshot,
            config::ipc_load_queue_snapshot,
            router::ipc_classify_url,
            http_dl::ipc_http_download,
            http_dl::ipc_http_verify,
            http_dl::ipc_http_pause,
            http_dl::ipc_http_resume,
            http_dl::ipc_http_cancel,
            http_dl::ipc_find_duplicate,
            http_dl::ipc_http_probe_link,
            http_dl::ipc_http_update_link,
            http_dl::ipc_http_set_options,
            torrent::ipc_torrent_add,
            torrent::ipc_torrent_list,
            torrent::ipc_torrent_status,
            torrent::ipc_torrent_pause,
            torrent::ipc_torrent_resume,
            torrent::ipc_torrent_cancel,
            sidecar::ipc_media_probe,
            sidecar::ipc_media_download,
            sidecar::ipc_media_pause,
            sidecar::ipc_media_resume,
            sidecar::ipc_media_cancel,
            sidecar::ipc_media_update_link,
            sidecar::ipc_inspect_file,
            sidecar::ipc_verify_portability,
            sidecar::ipc_sleep_module_status,
            sidecar::ipc_sleep_module_arm,
            sidecar::ipc_sleep_module_cancel,
            sidecar::ipc_sleep_module_on_event,
            paths::ipc_paths_info,
            paths::ipc_reset_download_dir,
            paths::ipc_pick_folder,
            reveal::ipc_reveal_path,
            journal::ipc_journal_list,
            journal::ipc_journal_get,
            journal::ipc_journal_clear,
            governor::ipc_engine_status,
            integrity::ipc_verify_file,
            integrity::ipc_ffmpeg_preset,
            integrity::ipc_verify_magnet,
            diagnostics::ipc_diagnostics_snapshot,
            diagnostics::ipc_export_support_log,
            diagnostics::ipc_cleanup_temp,
            locale::ipc_locale_get,
            locale::ipc_locale_set,
            locale::ipc_locale_list,
            profiles::ipc_profiles_list,
            profiles::ipc_profile_apply,
            profiles::ipc_profile_import,
            profiles::ipc_profile_export,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Omni Portable Downloader");
}

fn main() {
    run();
}
