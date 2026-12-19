# Changelog

All notable changes to Omni Portable Downloader are documented here.
This project follows [Keep a Changelog](https://keepachangelog.com/) and uses
[Semantic Versioning](https://semver.org/).

## [2.0.0] - 2026-12-19 - feature, portability & reliability upgrade

### Added

- **Bundled torrent engine + resolution (`resources/bin`, `torrent.rs`, build
  scripts):** ships **rqbit v9.1.0** (official GitHub release assets) —
  `resources/bin/rqbit.exe` (Windows x86_64) and `resources/bin/rqbit`
  (Linux amd64) with `RQbit-LICENSE.txt` (Apache-2.0). Build scripts copy the
  engine + license into `<dist>/bin/` and **fail** if no backend is bundled.
  `find_torrent_backend` resolves `<portable_root>/bin/rqbit(.exe)` or
  `bin/aria2c(.exe)` first, then `PATH`; `build_backend_command` puts rqbit
  global flags (`--disable-dht`, `--disable-dht-persistence`) before the
  `download` subcommand and adds `--exit-on-finish --disable-http-api`;
  `parse_progress_line` parses rqbit `↓` speed logs; `main.rs` logs the
  resolved backend at startup (`[torrent] backend = rqbit (...)`).
  `ipc_torrent_status` exposes `TorrentBackendStatus` (backend, path,
  rqbit/aria2c availability, bundled dir, active/paused counts, DHT state);
  raw backend/bin diagnostics live in Diagnostics → Torrent backend, not the
  idle sidebar.
- **Magnet normalization:** `normalize_torrent_source` supports v1 (`btih`),
  v2 (`btmh`) and hybrid magnets, drops malformed/truncated `tr=` trackers
  without failing the job, clips `dn`, requires a valid `xt`, passes
  `http(s)` / `.torrent` through. `ipc_verify_magnet` exposes `MagnetInfo`.
- **Torrent output paths:** `TorrentJob.output_path` persisted to the journal
  and emitted on events; `ipc_torrent_resume` reloads `kind == "torrent"`
  journals; pause/cancel persist and emit for restored jobs.
- **Completed / history actions:** final `output_path` persisted for HTTP,
  media and torrent jobs; **Open Folder** (`ipc_reveal_path`: Windows
  `explorer.exe /select`, Linux D-Bus `FileManager1` with XDG and
  custom-DE parent fallback) and **Copy Path** on every completed/history
  card; new `HistoryPanel.vue` with filter, Open Folder, Copy Path, Forget,
  verified/unverified chips and quarantine display; missing/moved files open
  the nearest existing parent.
- **Settings folder controls:** native **Browse** (`ipc_pick_folder`),
  **Reset to Portable Default** (`ipc_reset_download_dir`), `ipc_paths_info`
  (`PathsInfo` with resolved path, writability, mount/staging hint), relative
  paths and external drives/mount points with same-mount staging for atomic
  rename and cross-mount copy+fsync+rename.
- **Reboot-safe task journal (`journal.rs`):** per-job atomic JSON under
  `data/journal/<job_id>.json`; `ipc_journal_list`/`ipc_journal_get`/
  `ipc_journal_clear`; restores paused/queued/retrying HTTP, media and
  torrent jobs after restart.
- **Retry with exponential backoff + HTTP classification (`http_dl.rs`):**
  401/403/404/410 → `EXPIRED_LINK`, 429 → `RATE_LIMITED`, 5xx → `SERVER_ERROR`,
  checksum mismatch → `CHECKSUM_MISMATCH`, link mismatch → `LINK_MISMATCH`,
  pause → `PAUSED`, shutdown → resumable journal.
- **Update Download Link:** `ipc_http_probe_link` (`LinkProbe`: size,
  ETag/Last-Modified, range support, compatible, can_resume, reason,
  error_code), `ipc_http_update_link` (resume / fresh / explicit overwrite),
  `ipc_media_update_link` (rebuilds the full media request from the journal
  so all formats/qualities/trim options are preserved), and
  `UpdateLinkModal.vue` with mismatch disclosure and two-click overwrite
  confirmation.
- **Engine:** per-task + global speed limits (token bucket governor; media
  worker maps KB/s to yt-dlp `ratelimit` bytes/sec), queue concurrency,
  priority lanes (`high`/`normal`/`low`, `engine.default_priority`),
  `ipc_find_duplicate` URL/hash warnings, post-download SHA-256 verification
  + quarantine to `data/quarantine/`, one-click FFmpeg presets
  (`ipc_ffmpeg_preset`), JSON/YAML config profiles
  (`ipc_profiles_list`/`apply`/`import`/`export`), diagnostics snapshot with
  live process tree, redacted support-log export, sandboxed temp cleanup,
  extended sleep module (`sleep`/`hibernate`/`shutdown` actions,
  `after_complete`/`on_queue_idle`/`manual` triggers, verified gate), and
  locale cache engine (`ipc_locale_get/set/list` under `data/locales/`).
- **Schemas:** `schemas/task-journal.schema.json`,
  `schemas/config-paths.schema.json`, `schemas/link-rebind.schema.json`.
- **Docs:** `BUGFIX_REPORT.md`, `E2E_TEST_MATRIX.md`; build scripts scaffold
  the extended data tree (`journal`, `quarantine`, `profiles`, `locales`,
  `manifests`, `diagnostics`, `tmp/omni-staging`).

### Changed

- `config.rs`: `#[serde(default)]` throughout; new fields `locale`,
  `active_profile`, `duplicate_warning`, `retry_max_attempts`,
  `post_download_verify`, `engine.default_priority`, `sleep_module.action`,
  `sleep_module.require_all_verified`; shared `apply_config_patch`; extended
  `ensure_data_tree`.
- `errors.ts`: ordered mappings for the new backend codes (existing mappings
  and tests unchanged).
- `queue.ts`: full store upgrade — journal restore, priority/speed options,
  duplicate prompt, update-link modal state, history, open folder / copy path,
  locale, sleep event wiring.
- `media_worker.py`: reads `speed_limit_kbps` and maps to yt-dlp `ratelimit`.
- `config.example.json`, `README.md`, `PORTABILITY.md` updated for the new
  fields/paths.
- Build scripts create the new data directories and bundle rqbit 9.1.0 +
  `RQbit-LICENSE.txt` into `bin/`, hard-failing if no torrent backend is
  bundled, keeping all existing errorlevel, toolchain-preflight and onedir
  checks.

### Changed — release polish (idle sidebar, URL bar, sidebar scroll)

- `TorrentPanel.vue`: removed always-visible `backend: none` / `rqbit missing` /
  `aria2c missing` / `DHT` / `active` status pills and the idle red
  `NO_TORRENT_BACKEND` card + `Open bin folder`; idle panel now shows only a
  subtle empty hint (and a count chip when active/paused jobs exist). The
  backend diagnostic appears in the sidebar only after the operator queues a
  torrent/magnet and no backend resolves.
- `DiagnosticsPanel.vue`: new **Torrent backend** section (backend, path,
  rqbit/aria2c readiness, search path, active/paused counts, DHT,
  `Open bin folder`, missing-backend guidance) via `ipc_torrent_status`.
- `UrlBar.vue`: Expected SHA-256 collapsed behind a compact `SHA-256` toggle;
  paste-and-go honours a set hash; input row only renders when expanded or
  invalid.
- `styles.css`: explicit grid row `minmax(0, 1fr)`, `.main`/`.right`
  min-height 0, right rail `overflow-y: auto`, `overscroll-behavior: contain`,
  `scrollbar-gutter: stable`, bottom padding and `@media (max-height: 760px)`
  compaction so bottom controls are never clipped at 1366×768 or narrower.
- `run_all_tests.py`: `release_polish_idle_sidebar_scroll` updated — the
  sidebar must render the neutral `.torrent-hint` after a failed attempt and
  must not contain `status.bundled_dir`, `status.backend_path`,
  `Open bin folder` or `.torrent-nodiag`; `bundled_torrent_backend_binaries`
  added (total 42).

### Fixed - zero-warning release build + bundled torrent engine

- **Zero rustc warnings:** fixed all 9 warnings from
  `cargo build --release --features custom-protocol` without blanket
  `#[allow(dead_code)]`: `router.rs` `resolve_media_output` now
  `#[cfg(test)]`; `http_dl.rs` dead `RunCtx::job_started` field removed and
  orphaned `quarantine_artifact` removed (with unused `quarantine_file`
  import); `journal.rs` orphaned `write_sidecar` removed (unused
  `write_atomic_bytes` import); `reveal.rs` `file_uri` and `linux_candidates`
  gated `#[cfg(any(target_os = "linux", test))]`; `integrity.rs`
  `magnet_matches` wired into `governor.rs::find_duplicate`; `diagnostics.rs`
  `parse_proc_stat` gated `#[cfg(any(target_os = "linux", test))]`;
  `locale.rs` `invalidate` now called by `put()`.
  `RUSTFLAGS="-D warnings"` release build + test: 0 warnings, 77 passed
  (1 ignored live E2E run explicitly and passing).
- **rqbit 9.1.0 runtime fixes:** global `--disable-dht` is emitted before the
  `download` subcommand (after it rqbit exits 2), plus `--exit-on-finish`,
  `--disable-http-api`, `--disable-dht-persistence`; progress parser handles
  rqbit Unicode-arrow log lines; `build_backend_command` is pure and
  unit-tested.
- **Live E2E:** `live_magnet_download_uses_bundled_rqbit` (ignored) downloads
  `seed.bin` (524,288 B, SHA-256 `f931573f…5ca14`) from a loopback tracker
  seeder with bundled `rqbit.exe`; magnet normalization drops truncated `tr=`
  and keeps the valid one; rqbit exits 0.
- **Built-exe proof:** `build_windows.bat` produces
  `dist/OmniPortableDownloader-2.0.0-win-x64/bin/rqbit.exe` +
  `RQbit-LICENSE.txt`; launching the built exe logs
  `[torrent] backend = rqbit (...\bin\rqbit.exe)`; removing `bin\rqbit.exe`
  logs the no-backend warning naming `bin\` and `PATH`.
- **Third-party notice:** rqbit v9.1.0, Copyright 2021 Igor Katson,
  Apache-2.0 — https://github.com/ikatson/rqbit (license text shipped as
  `resources/bin/RQbit-LICENSE.txt` and copied to `<dist>/bin/`).

### Notes

- Linux binary and Linux runtime paths (D-Bus reveal, power actions, folder
  picker, live torrent download with the bundled rqbit ELF) were not executed
  on this Windows-only build host; the Linux build script path is
  syntax/token verified. See `E2E_TEST_MATRIX.md`.

## [Unreleased] - source hotfix

### Changed — AV false-positive hardening + toolchain preflight

- **PyInstaller sidecar switched from onefile+UPX to an onedir bundle
  (`workers/media-engine/media_worker.spec`, new
  `workers/media-engine/media_worker_version.txt`)**: `media_worker.exe` is
  now built as an ordinary console executable plus an `_internal/` support
  folder under `<root>/bin/media_worker/`, with `upx=False` in both `EXE` and
  `COLLECT`. This removes the two main Bitdefender/PyInstaller false-positive
  triggers: UPX packing and runtime self-extraction to `%TEMP%\_MEI*`. The
  worker embeds a Windows version-info resource (CompanyName, ProductName,
  FileVersion, LegalCopyright) and the application icon. Nothing is packed,
  obfuscated, or executed from a temp chain.
- **Worker resolution (`apps/desktop-ui/src-tauri/src/sidecar.rs`)**: resolves
  `bin/media_worker/media_worker(.exe)` first and keeps the legacy
  `bin/media_worker(.exe)` single-file path as a fallback; added unit test
  `worker_exe_resolution_prefers_onedir_then_legacy`.
- **Build preflight (`build_windows.bat`, `scripts/build_windows.bat`,
  `scripts/build-portable.ps1`, `build_linux.sh`, `scripts/build_linux.sh`)**:
  the scripts no longer trust `where cargo` / `command -v cargo` alone. They
  run `cargo --version` and `rustc --version` and stop with exact `rustup`
  repair commands if the active toolchain is incomplete (the old
  `cargo.exe is not applicable to the stable-x86_64-pc-windows-msvc toolchain`
  failure). The Windows bats also check `python -m PyInstaller --version` and
  require both `bin\media_worker\media_worker.exe` and
  `bin\media_worker\_internal` after the PyInstaller step; Linux scripts
  require `bin/media_worker/media_worker` and its `_internal` folder. All
  build scripts copy the new `AV-EXCLUSIONS.md` into the portable output.
- **Antivirus guidance (new `AV-EXCLUSIONS.md`, linked from `README.md` and
  `PORTABILITY.md`)**: documents why the packaging changes avoid false
  positives and lists Bitdefender Total Security folder exclusions for the
  source workspace, `.rustup`/`.cargo`, pip/PyInstaller cache and work dirs,
  Cargo `target`, `dist`, the drop folder, and the runtime portable folder;
  includes quarantine recovery, a toolchain repair sequence, checksum/worker
  smoke/PE metadata/ZIP integrity verification commands, and optional local
  signing notes (no certificate is shipped).
- **Tests (`run_all_tests.py`)**: added `av_packaging_hardening` (spec is
  onedir + no UPX + version resource, sidecar resolves the onedir worker,
  build scripts run rustc/cargo version preflight and verify onedir output,
  AV-EXCLUSIONS.md exists and is copied by every build script) and extended
  `regression_unit_inventory` with the new sidecar unit test. Total 35 tests.

### Fixed — 2.0.0 audit pass

- **Frontend error handling + state sync (`apps/desktop-ui/src/utils/errors.ts`,
  `stores/queue.ts`, `components/*.vue`)**: raw Rust/Tauri/worker rejections
  are now mapped to stable codes and actionable copy (`HTTP_4xx/5xx`,
  `NO_TORRENT_BACKEND`, `RANGE_UNSUPPORTED`, `CHECKSUM_MISMATCH`, `NO_FORMAT`,
  `UNAVAILABLE`, `AUTH_REQUIRED`, `NO_FFMPEG`, `DISK_FULL`, `ACCESS_DENIED`,
  `MOVE_FAILED`, `WORKER_TIMEOUT`, `WORKER_CRASH`, `NETWORK`, `TIMEOUT`,
  `CANCELLED`, `SHUTDOWN`, `BAD_URL`). Settings config now syncs into the
  Pinia store after save/reset; `ipc_torrent_add` is called with the queue
  `jobId` so torrent progress events bind to the right card; torrent terminal
  states (`completed`/`error`/`cancelled`) update the item; queue progress
  values are NaN/range guarded; `retry()` resubmits the stored media options
  in place instead of reopening the Format modal; `remove()` cancels active
  backend work first; classification failures surface as retryable cards.
- **Torrent panel + inspector + modals (`TorrentPanel.vue`, `Inspector.vue`,
  `Settings.vue`, `App.vue`, `UrlBar.vue`, `FormatModal.vue`, `AboutModal.vue`)**:
  the torrent poll interval is cleared on unmount and gains a Cancel action
  plus load/action error display; Inspector wraps `ipc_verify_portability`
  and sleep controls in error handling; Settings shows load/save/reset errors
  and exposes the sleep trigger/cancel-on-failure fields; inputs reject
  invalid URLs visibly; Escape closes the topmost modal; checkboxes are no
  longer stretched by the global input width rule.
- **Rust backend robustness (`http_dl.rs`, `config.rs`, `torrent.rs`,
  `router.rs`, `sidecar.rs`)**:
  - HTTP downloads use unique per-run part directories, clamp chunk counts to
    the remaining byte total (`<=32`), use ceiling-division chunk sizes, fall
    back to single-stream when ranges are unsupported, probe total size via
    HEAD with a ranged-GET `Content-Range` fallback, emit error progress on
    probe failure, reject HTTP 200 on multi-chunk range requests, avoid
    output filename collisions (`name (n).ext`), sanitize Windows reserved
    device names/trailing dots/spaces, validate every part before joining
    through a temp file + rename, and clean `HTTP_JOBS` on all exits.
  - `config.rs` sanitizes loaded and patched configs (modes, containers,
    resolutions, audio format/bitrate/sample rate, concurrency 1-16, chunks
    1-32, speed cap, sleep countdown/trigger), deep-merges nested object
    patches without dropping sibling fields, flushes to disk before committing
    in memory, and uses a collision-safe atomic write with a Windows replace
    fallback.
  - `torrent.rs`: `ipc_torrent_add` accepts an optional queue `job_id`
    (refusing to overwrite an active job), drains stderr on its own thread
    and keeps the tail for error messages, parses aria2c and rqbit progress
    lines, pauses/resumes via SIGSTOP/SIGCONT on Unix, and emits terminal
    events with state/message/size fields.
  - `router.rs`: `.torrent` detection ignores query strings/fragments; media
    output resolution enforces component-wise containment inside
    `data/downloads` and rejects missing/empty/escaping paths.
  - `sidecar.rs`: removed the long-lived worker PID from `child_pids` (false
    portability warning), line reads poll shutdown/cancel state every 100ms,
    streaming downloads share a locked worker pipe, cancel emits a terminal
    `cancelled` media event, short-file inspection zero-fills the header, and
    suspend checks command exit status.
- **Worker (`workers/media-engine/media_worker.py`)**: cooperative pause via
  `pause_flag` checked in both progress/postprocessor hooks; audio format
  `ogg` maps to yt-dlp's valid `vorbis` codec (`preferredcodec` no longer
  fails postprocessing); fragment progress no longer crashes when the
  fragment index is `0`.
- **Build scripts (`build_linux.sh`, `scripts/build_linux.sh`,
  `scripts/build_windows.bat`)**: Linux builds now fail with a clear error
  when `ffmpeg` or `ffprobe` could not be bundled (matching the Windows
  guard); the scripts copy of the Windows bat checks `errorlevel` after the
  pip upgrade and after copying the Tauri executable.
- **UI polish (`apps/desktop-ui/src/styles.css` + component markup)**: new
  dark aurora palette with layered depth, gradient brand mark, glass topbar
  and status chips, state-colored queue card rails, animated running progress
  shimmer, refined badges/empty state/scrollbars/focus rings, modal entry
  animations, and social handle cards in About. All version, copyright,
  developer credit, disclaimer, and social handle strings are unchanged.
- **Tests (`run_all_tests.py`)**: added `frontend_error_mapping` (static +
  Node runtime error mapping), `linux_ffmpeg_required`, `worker_pause_and_ogg_codec`,
  and `regression_unit_inventory`; required/attributed file lists include
  `src/utils/errors.ts`. Total 34 tests.

### Fixed — ffmpeg resolver + silent-audio hotfix

- **Windows build: reliable ffmpeg/ffprobe discovery + no `strip`
  warnings (`build_windows.bat`, `scripts/build_windows.bat`,
  `scripts/build-portable.ps1`, `scripts/resolve_ffmpeg.ps1`,
  `workers/media-engine/media_worker.spec`, `run_all_tests.py`)**:
  the build scripts previously only checked
  `apps\desktop-ui\src-tauri\resources\bin\` and `PATH`, so a build on a
  machine with ffmpeg installed elsewhere failed with
  `ffmpeg.exe not found anywhere`. Both .bat scripts now call the shared
  `scripts\resolve_ffmpeg.ps1` helper (also used by
  `build-portable.ps1`), which searches `OMNI_FFMPEG_BIN`/`FFMPEG_BIN`,
  the canonical `resources\bin`, project `bin`/`tools\ffmpeg`/`ffmpeg*`
  folders, a `%TEMP%\opd-ffmpeg-cache` cache, any remaining
  `dist\*\bin`, `PATH`, WinGet packages, Scoop, Chocolatey package dirs,
  Program Files, `Downloads`/`Desktop` ffmpeg folders, and the Python
  `static_ffmpeg` package. Valid binaries from a prior `dist\*\bin` are
  salvaged into the cache before `dist` is wiped. Every candidate is
  validated as a non-empty PE32/PE32+ image (MZ, `PE\0\0`, supported
  machine, optional-header magic) before it is copied; text stubs and
  16-bit images are rejected. If either tool is still missing, the build
  prints the exact target folders (`apps\desktop-ui\src-tauri\resources\bin\`
  and `dist\OmniPortableDownloader-2.0.0-win-x64\bin\`) and exits 1.
  Optional, opt-in sources: `OMNI_FFMPEG_ZIP=<local zip>` (offline
  extraction) and `OMNI_FFMPEG_AUTO_DOWNLOAD=1` / `OMNI_FFMPEG_URL=<url>`
  (network fetch only when configured; default build stays offline).
  `media_worker.spec` now uses `strip=not IS_WINDOWS` so PyInstaller no
  longer tries to spawn GNU `strip` on Windows `.pyd` files (the
  `FileNotFoundError: [WinError 2]` / `Failed to run strip` warnings);
  stripping remains enabled on Linux/macOS.
- **Silent downloads - saved videos had no playable audio
  (`workers/media-engine/media_worker.py`, `build_windows.bat`,
  `scripts/build_windows.bat`)**: two separate paths produced soundless
  files. (1) Without a bundled ffmpeg, the fallback chain ended in
  `bestvideo`/`bestaudio`, so yt-dlp selected a video-only stream and the
  worker reported `completed` for a file with zero audio tracks. Those
  selectors are removed; a no-ffmpeg build now only accepts single-file
  streams that carry audio, and otherwise fails with an explicit message
  naming the missing `ffmpeg.exe`/`ffprobe.exe` instead of shipping a
  silent video. (2) With ffmpeg, the old chain merged any video+audio pair
  into `.mp4` — e.g. AV1 video plus Opus audio copied from a WebM stream,
  which ffprobe accepts but Windows Media Player / Movies & TV cannot
  decode, so playback is silent. The mp4/mov chain now prefers
  `bestvideo[ext=mp4][vcodec^=avc1]+bestaudio[ext=m4a]` (H.264 + AAC) and
  the webm chain prefers VP9/webm + Opus/webm. Every finished file is
  stream-checked before placement via bundled `ffprobe`, with an
  in-process MP4/Matroska/AVI box parser as fallback when ffprobe is
  absent; a video download with `audio == 0` raises, retries the next
  candidate, and never reports `completed`. Audio that still isn't
  playable in the target container (Opus in mp4/mov) is re-encoded to AAC
  (`-c:v copy -c:a aac -b:a 192k -movflags +faststart`) before the move.
  The completed payload/log now carries `audio: {streams, codec,
  video_codec, source}`. Both Windows build scripts now **fail** when
  `ffmpeg.exe` or `ffprobe.exe` cannot be found instead of warning and
  shipping a portable build that cannot merge streams. `run_all_tests.py`
  gained `media_audio_track_guard` (chain assertions, MP4/EBML sniffers,
  worker video-only rejection over the stub yt-dlp, and—when ffmpeg is
  available—a real Opus-in-MP4 → AAC remux check).
- **Invalid `ffprobe.exe`/`ffmpeg.exe` could block the worker on a Windows
  16-bit error dialog (`workers/media-engine/media_worker.py`,
  `run_all_tests.py`)**: `probe_media_streams()` and
  `_ensure_compatible_audio()` now validate that the executable is a real
  PE32/PE32+ image (MZ header, `PE\0\0` signature, supported machine,
  optional-header magic) before spawning it, set Windows error mode
  (`SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX |
  SEM_NOOPENFILEERRORBOX`), pass `stdin=DEVNULL` and hard timeouts (20 s
  probe, 900 s remux), and log + fall back to the in-process
  ISO-BMFF/EBML/AVI container sniffers when ffprobe is missing, hangs, or
  exits non-zero. A text/truncated file named `ffprobe.exe` would otherwise
  be handed to the 16-bit subsystem, raising a modal "Unsupported 16-Bit
  Application" dialog that blocked `subprocess.run` until a human clicked
  OK. `run_all_tests.py`'s fake `ffmpeg.exe`/`ffprobe.exe` fixtures are now
  written as a real benign PE (copied from `where.exe` on Windows) instead
  of `b"stub"` text, so the test suite never touches the 16-bit loader.
- **Stray Windows console/terminal window on launch and during downloads
  (`main.rs`, `sidecar.rs`, `torrent.rs`, `media_worker.py`)**:
  `sidecar.rs` now spawns `media_worker.exe` through a new
  `crate::hide_console()` helper that calls
  `std::os::windows::process::CommandExt::creation_flags(CREATE_NO_WINDOW)`
  (`0x08000000`), so the console-subsystem PyInstaller worker runs with no
  console window while its stdin/stdout JSON-RPC pipes keep working. The
  same flag is applied to every other `Command::new` child: `taskkill` in
  `sidecar.rs`/`torrent.rs` and the `rqbit`/`aria2c` torrent backends.
  `media_worker.py` patches `subprocess.Popen` with `CREATE_NO_WINDOW`
  before importing `yt_dlp`, so ffmpeg/ffprobe grandchildren (which do not
  inherit the flag) also never flash a terminal. `main.rs` now compiles as
  a Windows GUI-subsystem binary unconditionally on Windows
  (`#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]`, no
  longer gated on `debug_assertions`), and routes `log` output to a new
  `AppLogger` that appends to `data/logs/app.log` alongside `env_logger`
  so diagnostics stay in `data/logs` without a console. `run_all_tests.py`
  gained `windows_no_console_wiring` covering the subsystem attribute,
  file logger, `hide_console` on every spawner, and the worker's
  subprocess patch.
- **Second media hang — stuck on `Post-processing (MoveFiles)...` after
  100% download (`media_worker.py`, `src-tauri/src/sidecar.rs`,
  `src-tauri/src/router.rs`, `stores/queue.ts`)**: downloads are now staged
  under `data/tmp/<job>-<pid>-<ms>/` (sidecar payload gained `temp_dir`), so
  yt-dlp's automatic `MoveFiles` postprocessor runs as a no-op inside its
  staging folder instead of moving the finished multi-hundred-MB file into
  `data/downloads`. The worker itself sanitizes the filename (Windows-illegal
  chars, trailing dots/spaces, reserved device names, 150-char cap), moves the
  finished file into `data/downloads` via `os.replace` (with cross-volume
  `shutil.move` fallback) and retries transient `PermissionError` locks,
  reuses an existing identical-size target, picks `" (2)"`, `" (3)"` ... on
  name collisions, logs every move/rename/permission error to
  `data/logs/media_worker.log`, and deletes the staging folder (including
  `.part`/`.ytdl` leftovers) in a `finally` block. `MoveFiles` progress is no
  longer shown to the UI, and a `MoveFiles` failure is a terminal error — it
  is excluded from the `_is_format_or_merge_failure` retry tokens, so it can
  never silently restart the whole download. After the file is verified on
  disk the worker emits a terminal progress event (`state: "completed"`,
  `percent: 100`, exact `path`) followed by the `completed` JSON line.
  `sidecar.rs` creates `data/tmp`, passes `temp_dir`, forwards `state`/`path`
  on `media://progress`, and validates the reported output through new
  `router::resolve_media_output` (non-empty file inside `data/downloads`, no
  path traversal); a `completed` result without a valid file is converted to
  a logged error instead of leaving the card stuck. `queue.ts` flips the job
  to `completed` from either the terminal progress event or the invoke
  result, clears the status message, sets progress to 100% and records
  `outPath`. `run_all_tests.py` gained a `media_movefiles_stall_fix`
  regression test (tmp staging, sanitizer, collision/reuse, leftover
  cleanup, terminal path, MoveFiles failure logged without format retries).
- **Duplicate / concatenated URL paste (`UrlBar.vue`, `App.vue`,
  `stores/queue.ts`, new `utils/url.ts`, `src-tauri/src/router.rs`)**:
  `normalizeUrl()` strips wrapping quotes/whitespace, keeps the first token of
  multi-link pastes, cuts a second glued scheme
  (`...watch?v=IDhttps://...watch?v=ID` becomes the first URL) and collapses
  exact doubled strings. The paste handler now calls `preventDefault()` and
  submits the clean link synchronously; the old `setTimeout(() => submit())`
  plus native paste appended the clipboard text to the existing input value,
  which is how `URLURL` was queued. `submitFromUrl`, `submitMedia`, `retry`,
  snapshot restore and the Rust `ipc_classify_url` command all normalize and
  validate before anything is stored or sent to the backend; identical active
  jobs are skipped.
- **`workers/media-engine/media_worker.py` format fallback + live progress**:
  format selection is now an ordered fallback chain instead of one selector.
  With ffmpeg/ffprobe it tries `bestvideo[height<=H][fps>=60]+bestaudio` ->
  `bestvideo[height<=H]+bestaudio` -> container-friendly `mp4/m4a` ->
  single-file `best` -> `best`; without ffmpeg/ffprobe in `bin/` it only
  selects single-file `best[ext=mp4][height<=H]/best[height<=H]/best`, so
  yt-dlp never demands a merge it cannot run. "Requested format is not
  available" and merge/postprocess failures log a fallback and retry the
  next candidate. yt-dlp gets a custom logger, `noprogress: True` and
  `postprocessor_hooks`, so stdout stays pure JSON; the worker emits an
  initial 0 B progress line, throttled-free live `downloaded_bytes`/percent
  updates, a 99% post-processing line, then `completed` with the real path.
  Errors are appended to `data/logs/media_worker.log` (via payload `log_dir`)
  and returned with their message for the job card.
- **`src-tauri/src/sidecar.rs` media streaming/error reliability**: replaced
  the per-call `BufReader::new(stdout)` with an unbuffered `read_line_raw`
  (the old reader read ahead and dropped progress JSON lines that arrived in
  the same chunk, stalling the UI at "0 B"); worker stderr is redirected to
  `data/logs/media_worker_stderr.log` instead of an unread pipe; the cancel
  branch no longer re-locks `self.worker` (deadlock) and dead workers are
  reaped then respawned; worker cwd is pinned to the portable root; payload
  now carries `log_dir` and `no_playlist`; errors append to
  `data/logs/media_errors.log`.
- **`build_windows.bat` + `scripts/build_windows.bat` step `[6/6]` checksum
  bug**: the inline PowerShell one-liner used
  `Set-Content -Path '$out\checksums.sha256'` inside single quotes, so `$out`
  never expanded and PowerShell threw `DirectoryNotFoundException`. Both
  scripts now call new `scripts/write_checksums.ps1 -OutDir "%OUT%"`, which
  resolves the folder with `Resolve-Path`, writes sorted
  `sha256␠␠relative/path` lines via `Join-Path`, excludes `checksums.sha256`
  itself on re-runs, and checks for failure; both scripts verify the file
  exists and check `errorlevel` before zipping (scripts variant also gained
  missing copy/zip errorlevel checks).
- **Author attribution**: every author credit line and 2026 copyright notice
  across the Rust sources, Vue UI, Python workers, build scripts, `LICENSE`,
  `README.md`, `PORTABILITY.md`, `CHANGELOG.md`, `version.json`,
  `Cargo.toml`, `package.json` and `tauri.conf.json` now spells the author
  **Moduka Mondal**. All seven social
  handles were already `ModukaMondal` / `moduka.mondal` / `moduka_mondal` and
  are unchanged. `run_all_tests.py` gained an `author_name_spelling` check
  that fails the suite if any misspelled surname variant or non-canonical
  credit line reappears.
- **`src-tauri/tauri.conf.json`**: removed the non-schema `_comment_license`
  key that made `tauri-build` abort with
  `unknown field '_comment_license', expected one of '$schema', ...`.
  The MIT copyright now lives only in schema-valid fields
  (`bundle.copyright`). Also dropped the stale `bundle.resources` entries
  for `resources/bin/*` (the build scripts stage sidecars into `dist/bin/`,
  not `src-tauri/resources/bin/`).
- **`src-tauri/Cargo.toml` + `build.rs` + build scripts**: added the
  `custom-protocol` feature (`tauri/custom-protocol`) and passed
  `--features custom-protocol` to every `cargo build --release`. Without it
  a standalone exe loads `devUrl` (`http://localhost:1420`) instead of the
  embedded frontend — the "localhost refused to connect /
  ERR_CONNECTION_REFUSED" screen. `build.rs` now prints a loud cargo warning
  when a release build is requested without the feature.
- **`src/stores/queue.ts`**: removed the explicit
  `defineStore<"queue", QueueStore>` generics, which erased the store's
  actions from the inferred type (`Store<"queue", QueueStore, {}, {}>`) and
  produced `TS2339: Property 'submitFromUrl' does not exist` and
  `TS2339: Property 'init' does not exist` in `App.vue`. The state shape is
  still typed via `state: (): QueueStore => ({ ... })`.
- **`src-tauri/capabilities/default.json` + `src-tauri/icons/*`**: added the
  capability file (core + dialog/fs/clipboard-manager/notification defaults
  for the `main` window) and the icons referenced by `bundle.icon`, both of
  which were missing from the source archive.
- **Rust compile errors** in the 2.0.0 tree:
  `torrent.rs` (`reg` used before its binding; `Path::to_str()` matched as
  `Result` instead of `Option`), `sidecar.rs` (`Child::id()` returns `u32`,
  not `Option<u32>`), and `http_dl.rs` (`reqwest::Response` no longer
  implements `AsyncRead` in 0.12 — switched to `Response::chunk()`).
- **`run_all_tests.py`**: `frontend_build` resolves `npm` via `shutil.which`
  so the `npm.cmd` shim launches on Windows instead of raising
  `FileNotFoundError`.

## [2.0.0] - 2026-01-15 - "Final Fix & Release"

### Summary

Complete rebuild replacing the 1.0.3 zero-dependency curl stub, with the
final stability/wiring fixes applied: real HTTP pause/resume/cancel with
safe range resume, real media progress streaming from yt-dlp through to the
Vue UI, real librqbit session management with pause/resume/cancel, atomic
`data/queue.json` persistence, and strict portability (including
`WEBVIEW2_USER_DATA_FOLDER` redirected into `./data/webview`).

### Added - final fix pass

- **HTTP pause / resume / cancel** (`http_dl.rs`): `ipc_http_pause`,
  `ipc_http_resume`, `ipc_http_cancel` wired to per-job atomic flags in a
  global `HTTP_JOBS` registry. The download loop checks both flags between
  every chunk read.
- **Safe range resume** (`http_dl.rs`): each `.part` chunk resumes from
  `start_byte + existing_len`. If a server replies `200 OK` instead of
  `206 Partial Content` on a ranged request, the chunk is reset cleanly
  instead of duplicating bytes - we explicitly detect this and truncate the
  part file.
- **Media progress streaming** (`media_worker.py`, `sidecar.rs`, `queue.ts`):
  `yt-dlp` `progress_hooks` emit `{"status":"progress",...}` lines on stdout
  during the download; the Rust side forwards each one to the UI as a
  `media://progress` Tauri event, then waits for the terminal
  `{"status":"completed"|"error"}` line. The Vue store applies progress to
  the matching queue item by `job_id`.
- **Trim for both video and audio** (`media_worker.py`): `-ss` / `-to`
  applied via `Merger` postprocessor args for video and `ExtractAudio`
  postprocessor args for audio.
- **Child PID tracking** (`sidecar.rs`): the worker PID is registered in
  `SidecarSupervisor::child_pids` on spawn; `terminate_all()` kills the
  worker and every tracked child. `ipc_media_cancel` kills the worker on
  cancel so yt-dlp / ffmpeg die immediately.
- **Real torrent session management** (`torrent.rs`): one shared `librqbit`
  `Session` rooted at `./data/torrents/`, created lazily on first
  `ipc_torrent_add`. Real `pause()` / `resume()` on the
  `ManagedTorrentHandle`. A single `stats_pump` task drains stats for every
  active torrent once per second and emits `torrent://progress` with the
  matching `job_id`. `TorrentRegistry::shutdown_all()` pauses every torrent
  and drops the session in `clean_shutdown()`.
- **Atomic `data/queue.json` persistence** (`config.rs`, `queue.ts`): the
  queue is persisted via `ipc_save_queue_snapshot` (debounced 500 ms) and
  restored on launch via `ipc_load_queue_snapshot`. Both `config.json` and
  `data/queue.json` are flushed atomically on `clean_shutdown()` and before
  the sleep module suspends.
- **WEBVIEW2 portability** (`main.rs`): `WEBVIEW2_USER_DATA_FOLDER` is set
  to `<portable_root>/data/webview` before the Tauri builder constructs the
  window, so no WebView2 state leaks into `%LOCALAPPDATA%`. The
  `verify-portability` IPC now checks this env var on Windows.
- **New IPC commands registered** (`main.rs`): `ipc_http_pause`,
  `ipc_http_resume`, `ipc_http_cancel`, `ipc_save_queue_snapshot`,
  `ipc_load_queue_snapshot`, `ipc_torrent_cancel`, `ipc_media_pause`,
  `ipc_media_resume`, `ipc_media_cancel`.
- **UI wiring** (`queue.ts`, `QueueList.vue`): the store now routes
  pause / resume / cancel to the correct IPC command based on the item's
  route, listens to `media://progress`, and persists/restores the queue
  snapshot.

### Added - initial 2.0.0

- **Tauri v2 + Vue 3 + TypeScript** desktop UI with its own window
  (`UrlBar`, `FormatModal`, `QueueList`, `TorrentPanel`, `Inspector`,
  `Settings`, `AboutModal`).
- **Rust backend** (`apps/desktop-ui/src-tauri/src/`):
  - `main.rs` - window lifecycle + `clean_shutdown()` hook that kills every
    tracked child PID on window close / SIGINT / SIGTERM, stops every
    active torrent, and flushes `config.json` + `data/queue.json`.
  - `config.rs` - portable `config.json` + `data/queue.json` with atomic
    temp -> rename flushes.
  - `router.rs` - URL classifier (`TorrentOrMagnet` / `DirectChunkedHttp` /
    `MediaPlatformExtractor`).
  - `http_dl.rs` - multi-chunk HTTP downloader with resume (`.part`
    segments) and SHA-256 verification of the joined file.
  - `torrent.rs` - `librqbit` wrapper for `.torrent` and `magnet:?` links,
    downloads land in `./data/torrents/`.
  - `sidecar.rs` - supervisor for `media_worker` and `ffmpeg`, plus the
    sleep module (45 s countdown, atomic flush, stay-awake-on-failure).
- **Python media worker** (`workers/media-engine/`):
  - `media_worker.py` - JSON-RPC over stdin/stdout, supports `probe` and
    `download` actions with `progress_hooks` streaming.
  - `inspector.py` - standalone binary / hex header + SHA-256 inspector.
  - `media_worker.spec` - PyInstaller spec for a single-file sidecar.
  - `requirements.txt` - `yt-dlp`, `mutagen`, `pyinstaller`.
- **Video quality & format control** - up to 4K / 1440p / 1080p / 720p /
  480p / 360p / 240p / 144p, 60 fps preference, start/end trim, mux to
  `MP4` / `MKV` / `WEBM` / `MOV` / `AVI` with real progress.
- **Audio quality, bitrate & format control** - 320 / 256 / 192 / 128 / 96 /
  64 kbps, sample rate options, EBU R128 loudness normalization, trim,
  cover art embedding, output to `MP3` / `WAV` / `FLAC` / `M4A` / `AAC` /
  `OGG` / `OPUS`.
- **Torrent & magnet support** via `librqbit` (DHT toggle in config).
- **Direct HTTP downloader** with multi-chunk range requests, resume, and
  SHA-256 verification against an optional `expected_sha256`.
- **Queue & reliability controls** - real-time progress, speed, ETA,
  pause / resume / cancel / retry, concurrency cap, duplicate handling.
- **File Inspector** panel - SHA-256, header hex, detected kind for any
  local file.
- **`verify-portability`** IPC command + UI button that walks the portable
  tree, checks `WEBVIEW2_USER_DATA_FOLDER`, and reports any path that
  escaped the root or any tracked child PID still alive.
- **Sleep module** - opt-in 45 s countdown, atomic flush before suspend,
  cancellable via generation token, stays awake on failure, never force
  power-off.
- **Build scripts** - `scripts/build-portable.ps1` (Windows) and
  `scripts/build-linux.sh` (Linux) that produce a portable folder, a
  redistributable archive (`.zip` / `.tar.gz`), a `version.json`, and a
  `checksums.sha256` manifest. The Windows build verifies ffmpeg has
  `libx264` / `aac` / `libmp3lame`.
- **Documentation** - `README.md`, `PORTABILITY.md`, this `CHANGELOG.md`,
  `config.example.json`, `version.json`.
- **MIT License** with explicit `Copyright (c) 2026 Moduka Mondal` in every
  source file, the `LICENSE`, the `About` modal, and release metadata.
- **Author & social handles** surfaced in the `About` modal: GitHub, GitLab,
  X / Twitter, Facebook, Instagram, Telegram, YouTube.

### Removed

- The 1.0.3 `src/main.rs` (~583 lines) that shelled out to system `curl`,
  opened `http://127.0.0.1:17831/` in an external browser, and rejected
  torrents / magnets.
- The 1.0.3 zero-dependency constraint. 2.0.0 pulls in `tauri`, `reqwest`,
  `librqbit`, `tokio`, `serde`, etc., all bundled into the portable binary.

### Fixed

- No more `ERR_CONNECTION_REFUSED` - the app launches its own window directly.
- No more torrent / magnet rejection - both are first-class routes now.
- No more fake success - HTTP downloads verify SHA-256, media downloads
  surface real ffmpeg / yt-dlp errors via the JSON-RPC `error` status and
  stream real progress via `media://progress`.
- No more orphan processes - `clean_shutdown()` kills the worker, every
  tracked child PID, and pauses/drops every active torrent.

---

## [1.0.3] - 2025-09-xx (legacy, superseded)

Minimal zero-dependency Rust binary that:

- Shelled out to system `curl` for direct HTTP downloads.
- Opened `http://127.0.0.1:17831/` in the user's default browser for the UI.
- Rejected `.torrent` and `magnet:?` links outright.
- Had no real media extraction, no video / audio format controls, no real
  portable torrent engine.

Replaced by 2.0.0. The 1.0.3 source is preserved in the git history for
reference.

---

Copyright (c) 2026 Moduka Mondal. MIT licensed.
