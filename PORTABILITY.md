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
| `data/downloads/`          | Default final media / HTTP / torrent output.         |
| `data/torrents/`           | Default torrent output / backend scratch.            |
| `data/logs/`               | Rotating logs (Rust + Python sidecar).               |
| `data/tmp/`                | Scratch (chunk `.part` files, ffmpeg intermediate, `omni-staging/`). |
| `data/webview/`            | WebView2 / WebKit local storage if it ever writes.   |
| `data/journal/`            | Per-job atomic journals (`<job_id>.json`).           |
| `data/quarantine/`         | Corrupt artifacts moved out of downloads after failed SHA-256 verification. |
| `data/profiles/`           | Imported JSON/YAML config profiles.                  |
| `data/locales/`            | `cache_locale_engine` language packs (`<code>.json`).|
| `data/manifests/`          | Exported manifests and profile snapshots.            |
| `data/diagnostics/`        | Redacted support-log exports and snapshots.          |
| `config.json`              | User settings (atomic temp -> rename).               |
| `queue.json`               | Persistent queue state (atomic temp -> rename).      |

The data tree is created on first launch by `config.rs::ensure_data_tree`.
`download_directory` defaults to `./data/downloads`; a user may point it at an
absolute drive/mount path (`D:\Media`, `/mnt/storage/Videos`). Staging is then
placed on the destination's volume when possible (same-mount atomic rename,
cross-mount copy + fsync + rename), while all app state stays under `data/`.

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
   download the user requested, plus DHT/tracker traffic from the bundled
   rqbit/aria2c torrent backend when a torrent job runs and DHT is enabled.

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

The sleep module (`power.rs`, `sidecar.rs`, `config.rs`) is:

- **Default off** (`sleep_module.enabled = false`).
- **45-second default countdown** (`sleep_module.countdown_seconds`),
  cancellable via a generation token (`NEXT_GENERATION` atomic). Arming a new
  countdown bumps the generation, which invalidates any in-flight countdown
  task.
- **Triggers:** `after_complete`, `on_queue_idle`, or `manual`. Events are
  routed through `ipc_sleep_module_on_event`; manual arming is also available
  from the Inspector panel.
- **Actions:** `sleep`, `hibernate`, or `shutdown` (`sleep_module.action`).
  Windows uses `SetSuspendState` and the standard shutdown API; Linux walks
  `systemctl` -> `loginctl` -> `/sys/power/state` -> `pm-*` -> `shutdown` /
  `poweroff` without installing or enabling any units; macOS uses `pmset`.
- **Verified gate:** when `sleep_module.require_all_verified` is true, a
  power action is refused while any completed journal entry is unverified.
- **Atomic flush before suspend** - `config.json`, `queue.json` and journals
  are flushed before the power call.
- **Stay-awake-on-failure** - if the OS power call returns an error, the
  module logs it and stays awake instead of retrying.
- **Never kills downloads** - the action only runs at the configured trigger
  with an idle/completed queue and a cancellable grace countdown.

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

1. Scaffold the full portable tree under `dist/OmniPortableDownloader-<ver>-<plat>/`
   including `data/{downloads,torrents,logs,tmp,webview,journal,quarantine,profiles,locales,manifests,diagnostics}`.
2. Copy the built Tauri binary to the portable root; the PyInstaller-built
   onedir `media_worker/` folder (`media_worker(.exe)` + `_internal/`), the
   bundled `ffmpeg`/`ffprobe`, and the shipped `rqbit` torrent engine
   (v9.1.0: `rqbit.exe` on Windows, `rqbit` on Linux) with its
   `RQbit-LICENSE.txt` (Apache-2.0) land inside `<root>/bin/` (runtime
   resolves `bin/` first, then `PATH`; a build with no torrent backend fails
   rather than warning).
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
