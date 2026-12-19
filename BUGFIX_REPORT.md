# Omni Portable Downloader 2.0.0 — Bug-Fix & Upgrade Report

**Version 2.0.0** · **MIT License** · **Copyright (c) 2026 Moduka Mondal** · **Developer by Moduka Mondal**

This report documents every defect fixed and every upgrade delivered in the
2.0.0 feature / portability / reliability pass. Version number, license,
attribution, `./data/` state layout and the strict no-registry / no-scheduler /
no-daemon / no-packing portability contract are unchanged.

---

## 0. Invariants preserved

| Invariant | Status |
|---|---|
| Version string `2.0.0` (`version.json`, `Cargo.toml`, `tauri.conf.json`, scripts) | unchanged |
| `Copyright (c) 2026 Moduka Mondal` / `Developer by Moduka Mondal` | unchanged |
| 7 social handles in README + About modal | unchanged |
| MIT License | unchanged |
| All state under `<portable_root>/data/` | unchanged + extended tree |
| No registry writes, no scheduled tasks, no cron, no systemd/launchd units, no daemons | unchanged |
| No packers/UPX; PyInstaller `onedir`, `upx=False` | unchanged |
| `sleep_module.enabled == false`, `countdown_seconds == 45` defaults | unchanged |
| `download_directory == "./data/downloads"` default | unchanged |
| No push to GitLab or GitHub | honoured |

---

## 1. Torrent / magnet backend bundling and discovery (`NO_TORRENT_BACKEND`)

**Defect.** Magnet links and `.torrent` files failed with `NO_TORRENT_BACKEND`
in the operator's extracted build: its `bin/` folder contained no torrent
engine, and no `rqbit`/`aria2c` was installed on `PATH`.

**Root causes (all fixed).**

1. **No engine binary in the source tree.** `resources/bin/` carried
   `ffmpeg`/`ffprobe` but no `rqbit`/`aria2c`, so there was nothing for a
   build script to bundle into `bin/`.
2. **Best-effort bundling hid the hole.** The build scripts copied a backend
   only "when available" and printed a non-fatal `WARNING` otherwise, so a
   dist with an empty `bin/` shipped as a successful build.
3. **PATH-only runtime discovery.** Without `bin/rqbit(.exe)` or a system
   install, the resolver found nothing and every magnet/`.torrent` job died
   with `NO_TORRENT_BACKEND`.
4. **rqbit global-flag ordering.** `--disable-dht` is a global clap option;
   when placed after the `download` subcommand, bundled rqbit 9.1.0 exits
   with code 2 (`error: unexpected argument '--disable-dht' found`, observed
   while validating the binary). A backend that was found would still fail
   before fetching a block.
5. **Progress parser knew only aria2c syntax.** rqbit logs
   `[0]: 12.50% (4.00 MiB / 32.00 MiB), ↓2.50 MiB/s, ↑0.10 MiB/s ...`; the
   parser only understood `DL:` tokens, so rqbit jobs showed no progress or
   speed even while downloading.
6. **Malformed `tr=` trackers reached the backend.** Truncated or garbage
   percent-encoded trackers in a magnet were handed through raw.
7. **Sidebar leaked raw diagnostics at idle.** The TORRENTS sidebar always
   rendered a red `NO_TORRENT_BACKEND` card with the resolved `bin/` path and
   an `Open bin folder` button on launch, before any torrent was queued.

**Fix.**
- **Bundled engine — rqbit v9.1.0 (official GitHub release assets):**
  - `apps/desktop-ui/src-tauri/resources/bin/rqbit.exe` — Windows x86_64,
    12,760,064 bytes, SHA-256
    `9fb0c0dbe63ea7ca04611039e0244e570d115e79d3a0d4ac2bba22b9d80f3cbc`;
    `rqbit.exe --version` → `rqbit 9.1.0`, exit 0.
  - `apps/desktop-ui/src-tauri/resources/bin/rqbit` — Linux amd64,
    28,630,928 bytes, SHA-256
    `921061a82ee6a6b26754c6367886b5b6b4ce5916d3edd5db79c6cd5f2c23499f`.
  - `apps/desktop-ui/src-tauri/resources/bin/RQbit-LICENSE.txt` — Apache-2.0,
    Copyright 2021 Igor Katson.
- **Build scripts hard-fail without a backend.** `build_windows.bat`,
  `scripts/build_windows.bat`, `build_linux.sh`, `scripts/build_linux.sh` and
  `scripts/build-portable.ps1` copy the engine from `resources/bin` into
  `<dist>/bin/`, copy `RQbit-LICENSE.txt` beside it, and abort
  (`goto :fail`, `exit 1`, `throw`) when neither `rqbit` nor `aria2c` is
  bundled.
- **`torrent.rs`:**
  - `find_torrent_backend(root)` checks `<portable_root>/bin/rqbit(.exe)`
    and `bin/aria2c(.exe)` **first**, then `PATH`.
  - `build_backend_command(...)` (pure, unit-tested) builds the exact argv:
    for rqbit the global `--disable-dht` (when DHT is off) and
    `--disable-dht-persistence` come **before** `download`, followed by
    `--output-folder <dir> --exit-on-finish --disable-http-api <source>`;
    aria2c gets `--seed-time=0 --summary-interval=5 -d <dir>` plus DHT-off
    switches. `hide_console` keeps the console child window hidden.
  - `parse_progress_line` understands both aria2c `DL:` lines and rqbit
    arrow logs (`↓2.50 MiB/s`).
  - `normalize_torrent_source` runs before backend lookup: valid `tr=`
    trackers survive, malformed/truncated ones are dropped, v1/v2/hybrid
    `xt` hashes are kept.
  - `ipc_torrent_add` keeps the actionable `NO_TORRENT_BACKEND` message
    naming the checked `bin/` folder when no backend exists.
- **Startup self-check log:** `main.rs` calls the same resolver once at
  startup and logs `[torrent] backend = rqbit (<root>\bin\rqbit.exe)` (or a
  warning naming the checked `bin/` and `PATH`), so a built portable app's
  `data/logs/app.log` records which engine it found.
- **UI:** idle `TorrentPanel` shows only a neutral hint; raw backend/bin
  diagnostics and `Open bin folder` live in `DiagnosticsPanel` (Torrent
  backend section); after a torrent attempt with no backend the sidebar
  shows a short pointer to that Diagnostics section.

**Third-party notice.**

| Component | Version | Source | License | Bundled files | SHA-256 |
|---|---|---|---|---|---|
| rqbit | 9.1.0 | https://github.com/ikatson/rqbit/releases/tag/v9.1.0 | Apache-2.0, Copyright 2021 Igor Katson | `resources/bin/rqbit.exe`, `resources/bin/rqbit`, `resources/bin/RQbit-LICENSE.txt` | `9fb0c0db…f3cbc` (win), `921061a8…3499f` (linux) |

`RQbit-LICENSE.txt` is copied into `<dist>/bin/` by every build script.

**Verification (executed on the Windows host).**
- `live_magnet_download_uses_bundled_rqbit` (`cargo test --release --features
  custom-protocol -- --ignored live_magnet`): loopback HTTP tracker + bundled
  `rqbit share` seeder. The raw magnet carried one valid tracker plus two
  truncated ones (`&tr=http%3A%2F%2F`, `&tr=udp%3A%2F%2F`). Normalized source
  kept only `tr=http://127.0.0.1:18080/announce`; bundled rqbit 9.1.0 exited 0
  (`All downloads completed, exiting`); `seed.bin` downloaded 524,288 bytes
  with SHA-256 `f931573f958b256de095baa68bb76be6db4dfff84a7e2e4f3dc7c8ff7175ca14`,
  identical to the seeded source file.
- Unit tests: `rqbit_command_places_global_flags_before_subcommand`,
  `aria2c_command_keeps_seed_time_zero_and_dht_switches`,
  `parses_real_rqbit_log_line_with_unicode_arrows`,
  `normalizes_magnet_drops_truncated_trackers_and_keeps_v2_hashes`,
  `rejects_magnet_without_valid_xt`.
- `windows_no_console_wiring`, `bundled_torrent_backend_binaries`,
  `upgrade_torrent_bundling_normalization` pass in `run_all_tests.py`.
- Windows dist built: `dist/OmniPortableDownloader-2.0.0-win-x64/bin/rqbit.exe`
  present with the same SHA-256, listed in `checksums.sha256`; built exe
  startup log line verified — see §13.

---

## 2. Magnet normalization: v1 / v2 / hybrid, malformed `tr=` trackers

**Defect.** Magnets with BitTorrent v2 (`btmh`) or hybrid `xt` pairs, and
magnets carrying truncated/garbage percent-encoded `tr=` parameters (or
malformed `xt`), were rejected or passed raw to the backend.

**Fix.** In `torrent.rs`:
- `normalize_torrent_source` canonicalizes `magnet:?` URIs:
  - keeps one or more valid `xt=urn:btih:<40 hex | 32 base32>` and
    `xt=urn:btmh:1220<64 hex>` (hybrid magnets keep both hashes),
  - validates tracker URLs (`valid_tracker_url`) and drops malformed /
    truncated `tr=` entries (`percent_decode_loose`, `percent_encode_query`)
    instead of failing the job,
  - clips `dn` to 200 chars, requires at least one valid `xt`,
  - passes `http(s)` URLs, local `.torrent` paths and `.torrent` URLs through.
- `ipc_torrent_add` rejects only sources with no valid `xt`
  (`INVALID_TORRENT_SOURCE:`).
- DHT, PEX and trackers follow `engine.torrent_enable_dht`, reported by
  `ipc_torrent_status` as `dht_enabled`.

**Verification.** Unit tests `normalizes_magnet_drops_truncated_trackers_and_keeps_v2_hashes`
and `rejects_magnet_without_valid_xt`; `ipc_verify_magnet` exposes the parsed
`MagnetInfo` for the Inspector/Settings UI.

---

## 3. Torrent status, output paths and controls

**Defect.** No backend status IPC; torrent cards had no persisted output path;
cancel/pause actions did not persist or emit when no live `rqbit`/`aria2c`
process was attached.

**Fix.**
- `TorrentBackendStatus { backend, backend_path, rqbit_available,
  aria2c_available, bundled_dir, active_count, paused_count, dht_enabled }`
  served by `ipc_torrent_status`.
- `TorrentJob` gains `output_path: Option<String>`; persisted to the journal
  and emitted on completed/progress events (`"path": output_path`).
- `ipc_torrent_resume` reloads the `kind == "torrent"` journal; `pause` and
  `cancel` update the journal and emit state even for orphaned/restored jobs.
- Output resolution (`resolve_torrent_output`) prefers the `dn` hint inside
  `data/torrents` (or configured external root).

---

## 4. Completed / history cards — Open Folder, Copy Path, persisted path

**Defect.** Completed cards offered only Remove; no output path was displayed
or persisted for media/torrent jobs; a missing/moved file produced no clean
fallback.

**Fix.**
- `http_dl.rs` / `sidecar.rs` / `torrent.rs` persist final `output_path` in
  the per-job journal and emit it on terminal events.
- `reveal.rs`: `ipc_reveal_path` — Windows `explorer.exe /select,"<path>"`;
  Linux D-Bus `org.freedesktop.FileManager1.ShowItems` with XDG fallback
  across GNOME Files, Dolphin/KDE, XFCE, COSMIC / Pop!_OS and custom forks;
  if the file is gone, opens the nearest existing parent (final clean
  fallback). Missing/moved files never crash the card.
- `queue.ts`: `openFolder`, `copyPath` (Tauri clipboard-manager plugin with
  `navigator.clipboard` fallback), `refreshHistory`, `clearHistory`;
  `HistoryPanel.vue` lists journal history with filter, Open Folder, Copy
  Path, Forget, verified/unverified chips and quarantine display.
- Every completed `QueueList.vue` and `HistoryPanel.vue` card shows the saved
  path, Open Folder, Copy Path and verified state.

---

## 5. Settings folder picker, reset, relative and external paths

**Defect.** Download directory was a text-only input; absolute drive/mount
paths had no staging strategy and relative paths were fragile.

**Fix.**
- `paths.rs`: `ipc_pick_folder` (native folder dialog), `ipc_reset_download_dir`
  (restores `./data/downloads`), `ipc_paths_info` →
  `PathsInfo { portable_root, configured, resolved, default_dir, external,
  exists, writable, same_mount_as_root, platform, staging_hint }`.
- `Settings.vue`: **Browse** button, **Reset to Portable Default** button,
  resolved-path info panel with writability/mount hint.
- Supports relative paths and absolute external drives / mount points
  (`D:\Media`, `/mnt/storage/Videos`).
- Same-mount staging: `.part` files stay on the destination volume and
  finalize with an atomic rename; cross-mount destinations copy to a staging
  file on the target volume, fsync, then rename.
- `config.example.json` and docs updated.

---

## 6. Reboot-safe Pause / Resume (task journal)

**New module `journal.rs`.** Every route (`http`, `media`, `torrent`) writes
one JSON journal per job to `data/journal/<job_id>.json` using temp-file +
rename atomic writes (`journal_version: 1`). Journal holds URL, state,
downloaded/total bytes, chunk sizes, ETag/Last-Modified, range support,
SHA-256, verification result, priority, speed limit, staging dir/mode,
quarantine path and route metadata (media options included).

- IPC: `ipc_journal_list`, `ipc_journal_get`, `ipc_journal_clear`.
- Frontend restores paused/queued/retrying jobs from `ipc_journal_list` on
  startup and merges them into the queue snapshot.
- HTTP pause keeps `.part` chunks so resume continues from recorded offsets;
  media pause flag is written through the worker protocol; torrent pause is
  persisted in the journal.
- Schema: `schemas/task-journal.schema.json`.

---

## 7. Retry with exponential backoff and HTTP error classification

**Defect.** Transient failures were terminal; there was no retry cadence and
no distinction between an expired link and a server hiccup.

**Fix.** `http_dl.rs`:
- `backoff_delay_ms(attempt)` exponential backoff with jitter, bounded by
  `retry_max_attempts`.
- Status classification:
  - `401 / 403 / 404 / 410` → `EXPIRED_LINK:` (offers Update Link),
  - `429` → `RATE_LIMITED:`,
  - `5xx` → `SERVER_ERROR:`,
  - checksum mismatch → `CHECKSUM_MISMATCH:` (artifact quarantined),
  - link mismatch → `LINK_MISMATCH:`,
  - user pause → `PAUSED: paused by user`,
  - shutdown → `"shutdown"` (journal marked paused, resumable).
- `errors.ts` carries ordered mappings for `PAUSED`, `EXPIRED_LINK`,
  `LINK_MISMATCH`, `RANGE_MISMATCH`, `RATE_LIMITED`, `SERVER_ERROR`,
  `RETRY_BACKOFF`, `VERIFY_FAILED`, `OUTPUT_REJECTED`, `INVALID_TORRENT`,
  explicit `CHECKSUM_MISMATCH` / quarantined, then the pre-existing mappings
  (all existing node tests unchanged).

---

## 8. Update Download Link (HTTP + media + torrent/magnet)

**Defect.** No way to swap a dead URL without losing the partial download or
re-specifying every option.

**Fix.**
- `http_dl.rs`:
  - `probe_new_link` / `ipc_http_probe_link` → `LinkProbe { job_id, old_url,
    new_url, previous_total_bytes, new_total_bytes, size_match,
    range_supported, etag, last_modified, suggested_filename, compatible,
    can_resume, reason, error_code? }` using HEAD/range probes.
  - `ipc_http_update_link` applies the new URL with explicit modes `resume`,
    `fresh` or `overwrite` (overwrite requires explicit confirmation in UI).
  - mismatch paths emit `LINK_MISMATCH` / `RANGE_MISMATCH` and never silently
    mix bytes from different content.
- `sidecar.rs`: `ipc_media_update_link` reloads the `kind == "media"` journal,
  rebuilds the exact `DownloadRequest` from recorded options (`mode`,
  `container`, `resolution`, `prefer_60fps`, `audio_format`,
  `audio_bitrate`, `trim_start`, `trim_end`, `normalize_loudness`,
  `embed_thumbnail`, `speed_limit_kbps`, `priority`, `expected_sha256`),
  swaps the URL, re-queues and re-runs. Identical behavior across MP4/MKV/
  WEBM/AVI and MP3/WAV/FLAC/AAC/Ogg.
- `torrent.rs`: `ipc_verify_magnet` validates replacement magnets.
- `UpdateLinkModal.vue`: probe panel, mismatch disclosure, **Resume partial**
  / **Download fresh** / **Overwrite existing** (two-click overwrite
  confirmation), and a non-HTTP update + re-run path.
- Schema: `schemas/link-rebind.schema.json`.

---

## 9. Engine upgrades

- **Per-task + global speed limits** (`governor.rs`, `http_dl.rs`,
  `media_worker.py`, `torrent.rs`): token-bucket governor; global
  `engine.speed_limit_kbps`; per-task limit via `ipc_http_set_options` and
  `speed_limit_kbps` on the queue item; media worker maps the limit to
  yt-dlp `ratelimit` (bytes/sec = KB/s × 1024).
- **Queue concurrency + priority lanes:** `engine.max_concurrent_jobs`,
  priorities `high` / `normal` / `low` (`Priority::parse`), default via
  `engine.default_priority`, `ipc_engine_status` live snapshot.
- **Duplicate URL / hash warnings:** `ipc_find_duplicate` against journals
  before queueing; `duplicate_warning` config toggle; `duplicatePrompt` in
  the store.
- **Post-download SHA-256 verification + magnet verification:** HTTP, media
  and torrent completions verify; optional expected SHA-256 from the URL bar
  (`64` hex validation); mismatches move the artifact to
  `data/quarantine/` and clear the downloads path (`CHECKSUM_MISMATCH`).
- **Quarantine:** `integrity.rs` / `verify_and_quarantine`; UI surfaces the
  quarantine path.
- **One-click FFmpeg presets:** `ipc_ffmpeg_preset` (`remux_mp4`, `remux_mkv`,
  `audio_mp3`, `audio_wav`, `audio_flac`, `audio_aac`, `metadata_strip`,
  `subtitle_srt`) exposed in `Inspector.vue`.
- **Manifests / profiles (JSON + YAML):** `profiles.rs` — `ipc_profiles_list`,
  `ipc_profile_apply`, `ipc_profile_import`, `ipc_profile_export`; built-in
  Low-Data / Max-Quality / Seeding profiles; `active_profile` persists in
  config; `serde_yaml` added.
- **Diagnostics:** `diagnostics.rs` — `ipc_diagnostics_snapshot` (live child
  process tree, journal counts, log paths, PIDs), `ipc_export_support_log`
  (redacted support-log export to `data/diagnostics/`),
  `ipc_cleanup_temp` (sandboxed cleanup of `data/tmp/omni-staging` only).
  `DiagnosticsPanel.vue` presents status, snapshot, export and cleanup.
- **Extended sleep module** (`power.rs`, `sidecar.rs`, `config.rs`): actions
  `sleep` / `hibernate` / `shutdown`; triggers `after_complete` /
  `on_queue_idle` / `manual`; verified-gate `require_all_verified` refuses the
  power action while any completion is unverified (`VERIFY_GATE:`); 45 s
  default grace countdown, cancellable. Windows uses `SetSuspendState` /
  shutdown API; Linux walks `systemctl` → `loginctl` → `/sys/power/state` →
  `pm-*` → `shutdown`/`poweroff` without installing any unit; macOS `pmset`.
- **Locale cache engine:** `locale.rs` — `ipc_locale_get/set/list` storing
  `<code>.json` under `data/locales/`; `locale` in config; `queue.ts`
  exposes `loadLocale` / `t`. JSON-RPC / IPC shapes documented in
  `schemas/`.

---

## 10. Build scripts, schemas, tests

- Build scripts scaffold the extended `data/` tree (`journal`, `quarantine`,
  `profiles`, `locales`, `manifests`, `diagnostics`, `tmp/omni-staging`) and
  bundle the shipped rqbit 9.1.0 engine (`resources/bin/rqbit.exe` or
  `resources/bin/rqbit`, plus `RQbit-LICENSE.txt`) into `bin/` on both
  platforms; a build with no torrent backend fails instead of warning.
- Existing errorlevel / toolchain preflight / onedir verification / FFmpeg
  validation are preserved.
- New JSON schemas in `schemas/`: `task-journal.schema.json`,
  `config-paths.schema.json`, `link-rebind.schema.json`.
- New `E2E_TEST_MATRIX.md`; `CHANGELOG.md` updated for this pass.
- `run_all_tests.py` extended (upgrade regression tests, bundled-binaries test)
  while keeping all original test names, tokens and forbidden-pattern checks.
  Total 42 tests (35 original + 7 upgrade/polish/bundling tests); `cargo test`
  in the suite now runs with `--features custom-protocol` so it matches the
  shipped build.

---

## 11. Release polish — clean idle sidebar, URL bar, sidebar scroll

**Defect (seen on launch).** The idle TORRENTS sidebar displayed an
always-visible red `NO_TORRENT_BACKEND` card plus `backend: none`,
`rqbit missing`, `aria2c missing`, `DHT on`, `active 0 · paused 0` pills and an
`Open bin folder` button; the Expected SHA-256 input always occupied a second
row under the URL bar; the right rail clipped bottom controls (FFmpeg presets,
subtitle/metadata actions, inspector) at standard 1366×768 window heights.

**Fix.**
- `TorrentPanel.vue`: removed the idle status pills and idle backend error
  card. The panel now shows only a subtle empty hint (and a count chip when
  active/paused jobs exist). After the operator queues a torrent/magnet with
  no backend available it renders one neutral `.torrent-hint` line pointing to
  **Diagnostics → Torrent backend**; the raw `bin/` path, `backend_path`,
  `bundled_dir` and `Open bin folder` button no longer render in the sidebar
  at all. DHT/backend details live only in Diagnostics.
- `DiagnosticsPanel.vue`: added a **Torrent backend** section (backend name,
  backend path, rqbit/aria2c readiness, search path, active/paused counts,
  DHT state, `Open bin folder`, missing-backend guidance) fetched via
  `ipc_torrent_status`.
- `UrlBar.vue`: Expected SHA-256 is collapsed behind a compact `SHA-256`
  toggle in the URL row; the input row renders only when expanded or when the
  hash is invalid. Paste-and-go also respects a set expected hash.
- `styles.css`: `grid-template-rows: 58px minmax(0, 1fr) 32px`, `.app-shell`
  overflow hidden, `.main > * { min-height: 0 }`, right rail with
  `overflow-y: auto`, `overscroll-behavior: contain`,
  `scrollbar-gutter: stable` and `padding-bottom: 18px`; compact panel
  spacing; `@media (max-height: 760px)` compaction so bottom controls are
  reachable/never clipped at 1366×768 or narrower widths.
- `run_all_tests.py`: `release_polish_idle_sidebar_scroll` guards the clean
  idle sidebar, diagnostics placement, SHA-256 collapse and scroll rules.

---

## 12. Zero-warning release build — 9 rustc warnings removed

`cargo build --release --features custom-protocol` emitted 9 `warning:` lines
(unused/dead-code analysis). Each was fixed at the source; no blanket
`#[allow(dead_code)]` was added and no test was removed.

| # | File | Symbol | Why it existed | How removed |
|---|---|---|---|---|
| 1 | `router.rs` | `resolve_media_output` | Test-facing wrapper around the legacy default-downloads check; production callers already use `resolve_media_output_in` with the configurable download directory | Gated `#[cfg(test)]` (router tests still compile and run) |
| 2 | `http_dl.rs` | `RunCtx::job_started` | Write-only bookkeeping field set at run start, never read | Removed field and its initializer |
| 3 | `http_dl.rs` | `quarantine_artifact` | Early local quarantine helper superseded by `integrity::verify_and_quarantine`; dead duplicate | Removed function; dropped the now-unused `quarantine_file` import |
| 4 | `journal.rs` | `write_sidecar` | Older sidecar writer superseded by the atomic journal path (`atomic_write_json`) | Removed function; dropped the now-unused `write_atomic_bytes` import |
| 5 | `reveal.rs` | `file_uri` | Linux D-Bus `FileManager1.ShowItems` `file://` URI helper; never referenced on Windows builds | Gated `#[cfg(any(target_os = "linux", test))]` |
| 6 | `reveal.rs` | `linux_candidates` | Linux desktop opener fallback list; never referenced on Windows builds | Gated `#[cfg(any(target_os = "linux", test))]` |
| 7 | `integrity.rs` | `magnet_matches` | Duplicate-detection helper for identical magnet info-hashes; written but never wired in | Wired into `governor.rs::find_duplicate` (`use crate::integrity::magnet_matches`) so duplicate checks match magnets across v1/v2/hybrid forms |
| 8 | `diagnostics.rs` | `parse_proc_stat` | Linux `/proc/<pid>/stat` parser used only by the Linux process-tree snapshot | Gated `#[cfg(any(target_os = "linux", test))]` |
| 9 | `locale.rs` | `invalidate` | Cache-eviction helper that `put()` bypassed by deleting the entry inline | `put()` now calls `self.invalidate(locale)` — one eviction path |

**Verification (fresh logs on this host).**
- `RUSTFLAGS="-D warnings" cargo build --release --features custom-protocol`
  → exit 0, **0 `warning` lines** (`build-warn-check.log`).
- `RUSTFLAGS="-D warnings" cargo test --release --features custom-protocol`
  → `77 passed; 0 failed; 1 ignored` (the ignored fast-path is the live magnet
  E2E test, run explicitly and passing — see §1/§13), **0 `warning` lines**
  (`test-warn-check.log`).

---

## 13. Verification status (factual)

- `cargo test --release --features custom-protocol`: **77 passed, 0 failed**
  (1 ignored live test).
- Live torrent E2E (`live_magnet_download_uses_bundled_rqbit`, run explicitly
  with `-- --ignored live_magnet`): passed — bundled rqbit 9.1.0
  downloaded `seed.bin` (524,288 bytes, SHA-256
  `f931573f958b256de095baa68bb76be6db4dfff84a7e2e4f3dc7c8ff7175ca14`) over a
  loopback tracker from a magnet whose two truncated `tr=` trackers were
  dropped by `normalize_torrent_source`; rqbit exit code 0.
- Zero-warning release build: `RUSTFLAGS="-D warnings"` build + test exit 0,
  0 warnings (§12).
- `npm run build` (`vue-tsc --noEmit && vite build`): clean.
- `python -m py_compile` on both worker Python files: clean.
- `python run_all_tests.py`: **42/42 pass** (including
  `bundled_torrent_backend_binaries` and the updated
  `windows_no_console_wiring`).
- `bash -n build_linux.sh`, `bash -n scripts/build_linux.sh`: exit 0 (Git
  Bash); `scripts/build-portable.ps1`: parses in PowerShell.
- Windows portable build (`build_windows.bat`): exit 0;
  `dist/OmniPortableDownloader-2.0.0-win-x64/bin/` contains `rqbit.exe`
  (12,760,064 bytes, SHA-256 `9fb0c0db…f3cbc`), `RQbit-LICENSE.txt`,
  `ffmpeg.exe`, `ffprobe.exe`, `media_worker/`; `checksums.sha256` has 45
  entries including `bin/rqbit.exe`.
- **Built-exe runtime proof (Windows):** the dist folder was copied to a
  scratch directory and `OmniPortableDownloader.exe` was launched there. The
  process stayed alive and `data/logs/app.log` recorded:
  `[portable] root = <scratch>\OmniPortableDownloader-2.0.0-win-x64` and
  `[torrent] backend = rqbit (<scratch>\...\bin\rqbit.exe)`. With
  `bin\rqbit.exe` removed and relaunched, the log recorded
  `[WARN] ... [torrent] no backend found; checked ...\bin and PATH (torrent
  jobs will fail with NO_TORRENT_BACKEND)`. Both runtime paths verified on
  the built binary.
- **Linux binary/build was not executed on this Windows-only host.** The
  Linux build script path is script-verified (syntax + token checks) and the
  Linux amd64 `rqbit` ELF (28,630,928 bytes) is bundled and checked for ELF
  magic in `bundled_torrent_backend_binaries`, but the compiled Linux app,
  DBus reveal path, Linux power paths and the Linux live torrent download
  have not been run here. They must be built and smoke-tested on a Linux
  machine (any distro with Rust, Node, Python, ffmpeg/ffprobe; scripts are
  distro-agnostic). See `E2E_TEST_MATRIX.md` section C.
- No push to GitLab or GitHub was performed.
