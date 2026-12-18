# Portability guarantees

**Omni Portable Downloader 2.0.0** - portable-mode specification.

This document is the canonical list of portability rules the application
follows. The `verify-portability` IPC command (`sidecar.rs::ipc_verify_portability`)
enforces a subset of these at runtime; the rest are enforced by code review and
the build scripts.

## 1. Portable root resolution

The **portable root** is the directory containing the executable in release
builds, or the workspace root in `cargo tauri dev`. `config.rs::resolve_portable_root`
is the single source of truth - no other module may invent paths.

## 2. Self-contained data tree

Every file the application writes lives under `<portable_root>/data/`:

| Path                       | Purpose                                              |
|----------------------------|------------------------------------------------------|
| `data/downloads/`          | Final downloaded media / HTTP files.                 |
| `data/torrents/`           | Torrent payload + librqbit state.                    |
| `data/logs/`               | Rotating logs (Rust + Python sidecar).               |
| `data/tmp/`                | Scratch (chunk `.part` files, ffmpeg intermediate).  |
| `data/webview/`            | WebView2 / WebKit local storage if it ever writes.   |
| `config.json`              | User settings (atomic temp -> rename).               |
| `queue.json`               | Persistent queue state (atomic temp -> rename).      |

The data tree is created on first launch by `config.rs::ensure_data_tree`.

## 3. Forbidden behaviors

The application **never**:

1. Writes to the Windows registry (`HKCU\Software\...` / `HKLM\...`).
2. Creates OS scheduled tasks (`schtasks` on Windows, `crontab` on Linux,
   `systemd` units on Linux, `launchd` plists on macOS).
3. Writes into the user's home directory (`~/.config`, `~/.local/share`,
   `%APPDATA%`, `%LOCALAPPDATA%`). Tauri's `app_config_dir()` is **not** used
   for any persistent state - only the portable root is. On Windows the
   `WEBVIEW2_USER_DATA_FOLDER` environment variable is set to
   `<portable_root>/data/webview` before the Tauri builder constructs the
   window, so WebView2's own state also stays inside the portable tree.
4. Spawns detached background processes that outlive the app. Every child PID
   is tracked in `SidecarSupervisor::child_pids` and killed in
   `clean_shutdown()`.
5. Force power-off or hibernate without a countdown.
6. Phones home for telemetry or analytics. The only network traffic is the
   download the user requested, plus librqbit DHT for torrents (when enabled).

## 4. Atomic file flushes

`config.json` and `queue.json` are written through
`config::atomic_write_text`:

1. Body is serialized to JSON.
2. Written to `<path>.tmp.<pid>`.
3. `fsync` is called on the temp file.
4. `fs::rename(temp, final)` - atomic on Windows and Linux when both paths
   are on the same filesystem.

A crash between step 2 and 4 leaves a `.tmp.<pid>` file but never a corrupt
canonical file.

## 5. Clean shutdown

`main.rs::clean_shutdown()` is wired to:

- The Tauri `WindowEvent::CloseRequested` handler.
- SIGINT and SIGTERM on Unix (via `tokio::signal::unix`).
- The tray-quit action when a tray is configured.

It performs the following, in order, idempotently:

1. Set the global `SHUTTING_DOWN` flag (every long-running worker checks this
   between chunks so close actually stops work in bounded time).
2. `SidecarSupervisor::terminate_all()`:
   - `kill()` the long-lived `media_worker(.exe)` child and `wait()` it.
   - Drain `child_pids` and `kill_pid()` each one (taskkill /F /T on Windows,
     kill -TERM on Unix).
3. Flush `config.json` atomically.
4. Flush `queue.json` atomically.

## 6. Sleep module

The sleep module (`sidecar.rs`) is:

- **Default off** (`sleep_module.enabled = false`).
- **45-second countdown** (`sleep_module.countdown_seconds`), cancellable via a
  generation token (`NEXT_GENERATION` atomic). Arming a new countdown bumps the
  generation, which invalidates any in-flight countdown task.
- **Triggered on demand** - the user clicks *Arm 45s countdown* in the
  Inspector panel. The trigger field (`on_queue_idle`) is reserved for future
  use; the current implementation is manual-arm only.
- **Atomic flush before suspend** - both `config.json` and `queue.json` are
  flushed before the system suspend call.
- **Stay-awake-on-failure** - if `suspend_system()` returns an error, the
  module logs it and stays awake instead of retrying.
- **Never force power-off** - the only OS calls are
  `SetSuspendState(FALSE, FALSE, FALSE)` on Windows (sleep, not hibernate),
  `systemctl suspend` on Linux, and `pmset sleepnow` on macOS. Power-off and
  hibernate are never invoked.

## 7. Runtime verification

The Inspector panel's *Verify portability* button calls
`ipc_verify_portability`, which:

1. Confirms every `data/*` subpath exists **and** is contained under the
   portable root (via `Path::starts_with`).
2. Counts tracked child PIDs - reports any that are still alive.
3. Returns a JSON report with `ok: bool` and `issues: string[]`.

The check is best-effort and conservative; a clean report is necessary but not
sufficient. Full portability also depends on the bundled `ffmpeg`,
`ffprobe`, and `media_worker` all living under `<root>/bin/` and not relying
on any system-installed dependencies. The media worker is a PyInstaller onedir
bundle at `<root>/bin/media_worker/media_worker(.exe)` next to its `_internal/`
support folder, so nothing is unpacked to `%TEMP%` at runtime (the legacy
single-file `<root>/bin/media_worker(.exe)` path remains a fallback).

## 8. Build-time verification

Both `build-portable.ps1` and `build-linux.sh`:

1. Scaffold the full portable tree under `dist/OmniPortableDownloader-<ver>-<plat>/`.
2. Copy the built Tauri binary into `<root>/bin/`; the PyInstaller-built
   onedir `media_worker/` folder (`media_worker(.exe)` + `_internal/`) and the
   bundled `ffmpeg`/`ffprobe` also land inside `<root>/bin/`.
3. Generate `version.json` with the version, platform, channel, author and
   license.
4. Generate `checksums.sha256` with one `<sha256>  <relative-path>` line per
   file in the portable tree.
5. Package the whole folder as a `.zip` (Windows) or `.tar.gz` (Linux).

A user can verify a downloaded archive by extracting it and running:

```bash
sha256sum -c checksums.sha256     # Linux
Get-Content checksums.sha256 | ForEach-Object { ... }   # Windows
```

Antivirus false-positive notes and the Bitdefender folder exclusions that keep
local builds (and the Rust toolchain) from being quarantined are documented in
[AV-EXCLUSIONS.md](./AV-EXCLUSIONS.md). The rebuild's onedir, non-UPX worker
layout is part of the portability contract: nothing is unpacked to `%TEMP%` at
runtime.

---

Copyright (c) 2026 Moduka Mondal. MIT licensed.
