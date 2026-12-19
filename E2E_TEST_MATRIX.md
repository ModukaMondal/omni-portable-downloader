# Omni Portable Downloader 2.0.0 — E2E Test Matrix

**Version 2.0.0** · **MIT License** · **Copyright (c) 2026 Moduka Mondal** · **Developer by Moduka Mondal**

Platform legend:

- **Automated (host)** — executed on the Windows build host during this pass
  and passing.
- **Script-verified** — build/script path validated on this host (syntax
  check + `run_all_tests.py` token assertions), no runtime execution.
- **Not executed on host** — Linux-only runtime; must be run on a Linux
  machine because this build host is Windows-only (no WSL/Docker available).

Target distro matrix for the Linux column: Ubuntu/Debian, Fedora, Arch,
Pop!_OS/COSMIC and a custom DE/OS fork (e.g. a GNOME/KDE fork with a
renamed file manager). The app is distro-agnostic: no hardcoded package
manager, desktop environment or init system.

---

## A. Windows host verification (executed)

| ID | Area | Scenario | Expected | Evidence | Status |
|---|---|---|---|---|---|
| W-01 | Unit tests | `cargo test --release --features custom-protocol` | 77 tests pass (1 ignored live E2E, run separately) | cargo test output | Automated (host) |
| W-02 | Release tests | `cargo test --release --features custom-protocol` via `run_all_tests.py` | pass | `rust_unit_tests` | Automated (host) |
| W-03 | Frontend build | `npm run build` (`vue-tsc --noEmit && vite build`) | clean build | vite output | Automated (host) |
| W-04 | Python syntax | `py_compile` all worker Python | clean | `python_syntax` | Automated (host) |
| W-05 | JSON-RPC | inspector / media_worker JSON-RPC self-tests | pass | `inspector_json_rpc`, `media_worker_json_rpc` | Automated (host) |
| W-06 | Portability | no registry / scheduled task / cron / systemd patterns | no matches | `no_forbidden_patterns` | Automated (host) |
| W-07 | Attribution | canonical name spelling and credit lines | 0 issues | `author_name_spelling` | Automated (host) |
| W-08 | Config | `config.example.json` defaults (portable path, sleep off, 45 s) | pass | `config_example_json` | Automated (host) |
| W-09 | Error mapping | `errors.ts` code classification + node runtime cases | pass | `frontend_error_mapping` | Automated (host) |
| W-10 | Regression suite | full `python run_all_tests.py` | all 42 pass | suite output | Automated (host) |
| W-11 | Schemas | 3 JSON schema documents parse as JSON | valid | python json.load | Automated (host) |
| W-12 | Build scripts | `bash -n` syntax of Linux scripts | exit 0 | Git Bash | Automated (host) |
| W-13 | Zero-warning build | `RUSTFLAGS="-D warnings" cargo build --release --features custom-protocol` and same for `cargo test` | exit 0, 0 `warning` lines | `build-warn-check.log`, `test-warn-check.log` | Automated (host) |
| W-14 | Bundled torrent engine | `resources/bin/rqbit.exe` (PE), `resources/bin/rqbit` (ELF), `RQbit-LICENSE.txt` (Apache-2.0); build scripts fail when no backend is bundled | all present, valid headers/license, hard-fail tokens | `bundled_torrent_backend_binaries` | Automated (host) |
| W-15 | Live magnet download E2E | loopback HTTP tracker + bundled `rqbit share` seeder; magnet carries one valid `tr=` and two truncated `tr=` values | truncated trackers dropped, bundled rqbit exit 0, `seed.bin` 524,288 B, SHA-256 `f931573f…5ca14` matches source | `live_magnet_download_uses_bundled_rqbit` (`cargo-live-magnet.log`) | Automated (host) |
| W-16 | Portable Windows build | `build_windows.bat` | exit 0; `bin/rqbit.exe` 12,760,064 B + `bin/RQbit-LICENSE.txt`; `rqbit.exe --version` → `rqbit 9.1.0`; `checksums.sha256` 45 entries incl. `bin/rqbit.exe` | build log + dist listing | Automated (host) |
| W-17 | Built-exe runtime detection | copy dist to scratch, launch `OmniPortableDownloader.exe` | stays alive; `data/logs/app.log` logs `[torrent] backend = rqbit (<root>\bin\rqbit.exe)` | scratch `app.log` | Automated (host) |
| W-18 | Built-exe no-backend warning | remove `bin\rqbit.exe` from scratch copy, relaunch | `app.log` logs `[WARN] ... [torrent] no backend found; checked <root>\bin and PATH (torrent jobs will fail with NO_TORRENT_BACKEND)` | scratch `app.log` | Automated (host) |
| W-19 | PowerShell build script parse | parse `scripts/build-portable.ps1` with PowerShell parser | 0 parse errors | parser result | Automated (host) |

## B. Feature matrix — Windows (runtime E2E to repeat interactively)

| ID | Feature | Steps | Expected | Automated evidence |
|---|---|---|---|---|
| WF-01 | Torrent backend resolution | bundled `rqbit.exe` in `bin/`, open TORRENTS | built app logs `[torrent] backend = rqbit (...)`, Diagnostics shows backend + path, active/paused counts | `live_magnet_download_uses_bundled_rqbit`, built-exe `app.log`, `torrent` unit tests |
| WF-02 | No backend diagnostic | remove both backends, add magnet | job fails with actionable `NO_TORRENT_BACKEND` naming `bin/`; sidebar hint points to Diagnostics | `torrent` tests + `errors.ts` mapping + built-exe no-backend log |
| WF-03 | Magnet v1 / v2 / hybrid | add magnet with `btih`, `btmh`, both | normalized, accepted | `normalizes_magnet_drops_truncated_trackers_and_keeps_v2_hashes` |
| WF-04 | Malformed `tr=` | add magnet with truncated/garbage trackers | dropped, job still accepted | same unit test |
| WF-05 | Invalid magnet | magnet with no valid `xt` | rejected with `INVALID_TORRENT_SOURCE` | `rejects_magnet_without_valid_xt` |
| WF-06 | `.torrent` file / URL | add local path and http URL | passes through to backend | `torrent.rs` `normalize_torrent_source` |
| WF-07 | Completed card Open Folder | complete HTTP/media/torrent job | path shown; Open Folder selects file in Explorer (`/select,`); Copy Path copies | `reveal.rs`, `QueueList.vue` tokens |
| WF-08 | Missing/moved output | delete output then Open Folder | opens nearest existing parent folder, no crash | `reveal.rs` fallback |
| WF-09 | History panel | open History, filter, Open Folder/Copy Path/Forget | journal history listed with path/verified state | `HistoryPanel.vue` |
| WF-10 | Browse folder | Settings → Browse | native picker returns path, saved to config | `paths.rs` `ipc_pick_folder` |
| WF-11 | Reset to Portable Default | Settings → Reset | directory returns to `./data/downloads` | `ipc_reset_download_dir` |
| WF-12 | External drive staging | set `D:\Media`, download large file | staging on `D:`, atomic finalize; `same_mount_as_root` truthful | `paths.rs` `staging_hint` |
| WF-13 | Cross-mount staging | destination on another volume | temp staging on target volume, copy + fsync + rename | `paths.rs` / `http_dl.rs` |
| WF-14 | Pause / Resume reboot-safe | pause HTTP job, restart app | job restored from journal, resumes from recorded bytes | `journal.rs` tests |
| WF-15 | Retry backoff | simulate 5xx/429 | exponential backoff, `SERVER_ERROR`/`RATE_LIMITED`, retry count shown | `http_dl.rs` `backoff_delay_ms` |
| WF-16 | Expired link | 404/410 on download | `EXPIRED_LINK`, Update Link offered | `http_dl.rs` classification |
| WF-17 | Update Link probe | probe replacement URL | size/ETag/range probe shown, compatibility reported | `probe_new_link` unit/compile |
| WF-18 | Fresh vs overwrite | mismatch → choose fresh; choose overwrite (two-click) | fresh restarts; overwrite explicit; mismatch writes quarantined | `UpdateLinkModal.vue` |
| WF-19 | Media Update Link | paused media job → update URL | resumes with identical format/quality/trim options | `sidecar.rs` `ipc_media_update_link` |
| WF-20 | Per-task speed limit | set KB/s in card | speed throttled via governor | `governor.rs` tests |
| WF-21 | Priority lanes | set high/normal/low | high scheduled first under concurrency cap | `governor.rs` tests |
| WF-22 | Duplicate warning | add same URL / expected SHA-256 | duplicate prompt before queueing | `ipc_find_duplicate`, `queue.ts` |
| WF-23 | Post-download verify | corrupt artifact / wrong expected SHA-256 | `CHECKSUM_MISMATCH`, moved to `data/quarantine/` | `integrity.rs`, `http_dl.rs` |
| WF-24 | FFmpeg presets | Inspector → preset buttons | remux/extract operations complete | `ipc_ffmpeg_preset` |
| WF-25 | Profiles | import/export JSON + YAML, apply | config applied, `active_profile` set | `profiles.rs` tests |
| WF-26 | Diagnostics | snapshot, export support log, cleanup temp | process tree/logs shown; export redacted; temp cleaned only under `data/tmp/omni-staging` | `diagnostics.rs` |
| WF-27 | Sleep module | arm countdown, cancel, verified-gate | cancellable 45 s default; refuses while unverified; sleep/hibernate/shutdown honored | `power.rs`, `sidecar.rs`, `config.rs` |
| WF-28 | Locale cache | set/get/list locale | `<code>.json` stored under `data/locales/` | `locale.rs` |
| WF-29 | URL bar SHA-256 | paste bad length vs 64 hex | bad length rejected; valid passed to request | `UrlBar.vue` |
| WF-30 | Portability verify | run Verify Portability | reports tree + no stray PID | `sidecar.rs` |
| WF-31 | Legacy features | video/audio format & quality, trim, normalize, thumbnail, Inspector | unchanged behavior | existing tests |
| WF-32 | Idle TORRENTS sidebar | launch app, no torrent attempted | no status pills, no red `NO_TORRENT_BACKEND` card, no `Open bin folder`; only subtle empty hint | `release_polish_idle_sidebar_scroll` |
| WF-33 | Torrent attempt without backend | queue magnet with no rqbit/aria2c | sidebar shows neutral `.torrent-hint` pointing to Diagnostics → Torrent backend; `NO_TORRENT_BACKEND` job error names `bin/`; raw path/`Open bin folder` only in Diagnostics | `TorrentPanel.vue` `showBackendDiagnostic`/`torrent-hint`, `release_polish_idle_sidebar_scroll` |
| WF-34 | Diagnostics backend panel | open Diagnostics | backend, path, rqbit/aria2c readiness, search path, counts, DHT, Open bin folder | `DiagnosticsPanel.vue` |
| WF-35 | URL bar SHA-256 toggle | click `SHA-256`, enter hash, click again | field collapsed by default, expands on toggle, value preserved and sent on submit/paste | `UrlBar.vue` `showSha` |
| WF-36 | Sidebar scroll at 1366×768 | inspect bottom controls in right rail | Inspector, FFmpeg presets, subtitle/metadata actions reachable via scroll, never clipped | `styles.css` scroll rules + max-height compaction |
| WF-37 | Bundled rqbit magnet download | magnet with malformed `tr=` against running seeder/tracker | bundled rqbit 9.1.0 downloads file, exit 0, output SHA-256 matches source | `live_magnet_download_uses_bundled_rqbit` output (W-15) |

## C. Linux — script-verified on Windows, runtime NOT executed on host

Build path validated on this host:

| ID | Check | Evidence | Status |
|---|---|---|---|
| L-01 | `build_linux.sh` bash syntax | `bash -n` exit 0 | Automated (host) |
| L-02 | `scripts/build_linux.sh` bash syntax | `bash -n` exit 0 | Automated (host) |
| L-03 | ffmpeg/ffprobe required tokens | `linux_ffmpeg_required` | Automated (host) |
| L-04 | onedir worker checks + toolchain preflight | `av_packaging_hardening` | Automated (host) |
| L-05 | data dirs incl. journal/quarantine/profiles/locales/manifests/diagnostics/omni-staging | build-script tokens | Automated (host) |
| L-06 | torrent backend bundling into `bin/` | build-script tokens + bundled rqbit 9.1.0 ELF in `resources/bin` | Automated (host) |
| L-07 | license copy `RQbit-LICENSE.txt` into `bin/`; hard fail when no backend | build-script tokens + `bundled_torrent_backend_binaries` | Automated (host) |

Runtime E2E to execute on a Linux machine (per distro: Ubuntu/Debian, Fedora,
Arch, Pop!_OS/COSMIC, custom fork):

| ID | Area | Scenario | Expected | Status |
|---|---|---|---|---|
| L-10 | Build | `bash build_linux.sh` | portable dir built, worker onedir present, `bin/ffmpeg`/`ffprobe` present, data dirs scaffolded | Not executed on host |
| L-11 | Torrent backend | place `rqbit` or `aria2c` executable in `bin/` (or PATH) | TORRENTS panel shows backend + path; magnet accepted | Not executed on host |
| L-12 | Torrent v1/v2/hybrid | add hybrid magnet, bad `tr=` | normalized, downloaded, output path shown | Not executed on host |
| L-13 | Reveal | Open Folder on completed job (GNOME Files, Dolphin, Thunar, COSMIC Files, custom fork) | D-Bus `FileManager1.ShowItems` or XDG/parent fallback opens correct folder | Not executed on host |
| L-14 | Folder picker | Browse in Settings (GTK/portal/Qt dialog) | folder chosen, config saved | Not executed on host |
| L-15 | External mount | set `/mnt/storage/Videos`, download | staging on that mount, atomic rename; cross-mount copy+fsync path when needed | Not executed on host |
| L-16 | Pause/Resume | pause, close app, relaunch | journal restores job, resumes from offset | Not executed on host |
| L-17 | Update Link | expire URL, update link resume/fresh/overwrite | compatibility probe + chosen mode works | Not executed on host |
| L-18 | Sleep module | action sleep/hibernate/shutdown | `systemctl`/`loginctl`/`/sys/power/state`/`pm-*`/`shutdown` path invoked without installing any unit; verified gate blocks unverified | Not executed on host |
| L-19 | Diagnostics/temp cleanup | cleanup temp | only `data/tmp/omni-staging` touched | Not executed on host |
| L-20 | Locale cache | set locale | `data/locales/<code>.json` written | Not executed on host |
| L-21 | No forbidden services | app runs, no systemd/cron/launchd artifact created | no unit files, no crontab entries | Not executed on host |
| L-22 | Idle sidebar + scroll | launch on Linux at 1366×768 | clean TORRENTS hint (no backend pills/error card), right rail scroll reaches Inspector/FFmpeg presets without clipping, URL bar SHA-256 collapsed | Not executed on host |
| L-23 | Live magnet download with bundled `rqbit` (ELF) | bundled `bin/rqbit` against a running seeder/tracker with malformed `tr=` | normalized source, rqbit exit 0, output SHA-256 matches source, startup log `[torrent] backend = rqbit` | Not executed on host |

---

## D. Repeat commands

Windows host:

```powershell
cd apps\desktop-ui\src-tauri
$env:RUSTFLAGS = "-D warnings"
cargo build --release --features custom-protocol
cargo test --release --features custom-protocol
# live torrent E2E (needs OMNI_E2E_MAGNET, OMNI_E2E_OUT,
# OMNI_E2E_EXPECT_SHA256 and a running tracker/seeder; see torrent.rs):
cargo test --release --features custom-protocol -- --ignored live_magnet --nocapture
Remove-Item Env:RUSTFLAGS
cd ..\..
npm run build
cd ..\..
python run_all_tests.py
cmd /c build_windows.bat
```

Linux host (distro-agnostic):

```bash
cd apps/desktop-ui/src-tauri && cargo test --release --features custom-protocol
cd ../.. && npm install && npm run build
cd ../.. && python3 run_all_tests.py
bash build_linux.sh
```

Note: the Linux binary and Linux-only runtime paths (D-Bus reveal, power
actions, folder picker) were not executed on this Windows host. This matrix
records them as pending Linux runtime verification rather than passed.
