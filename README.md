# Omni Portable Downloader

**Version 2.0.0** &middot; **MIT License** &middot; **Developer by Moduka Mondal**

A standalone, portable desktop downloader that handles **video, audio, direct
HTTP files, and torrents / magnets** from one self-contained window. No
external browser, no `ERR_CONNECTION_REFUSED` tab, no registry writes, no
scheduled tasks - just double-click the executable and the app's own UI opens.

This 2.0.0 release is a **complete rebuild** that replaces the legacy 1.0.3
zero-dependency curl stub. The 1.0.3 build shelled out to system `curl`, opened
`http://127.0.0.1:17831/` in an external browser, rejected torrents/magnets
outright, and lacked real media extraction, video/audio format & quality
controls, and a real portable torrent engine. 2.0.0 fixes all of that.

---

## Table of contents

1. [Author & license](#author--license)
2. [Features](#features)
3. [Architecture](#architecture)
4. [Repository layout](#repository-layout)
5. [Building from source](#building-from-source)
6. [Antivirus / Bitdefender notes](#antivirus--bitdefender-notes)
7. [Configuration](#configuration)
8. [Keyboard shortcuts](#keyboard-shortcuts)
9. [Portability guarantees](#portability-guarantees)
10. [Legal disclaimer](#legal-disclaimer)

---

## Author & license

- **License:** [MIT](./LICENSE) - `Copyright (c) 2026 Moduka Mondal`
- **Developer:** Moduka Mondal
- **Repository:** https://github.com/ModukaMondal/omni-portable-downloader

### Connect with the developer

| Platform    | Handle            | URL                                                            |
|-------------|-------------------|----------------------------------------------------------------|
| GitHub      | `ModukaMondal`    | https://github.com/ModukaMondal                                |
| GitLab      | `ModukaMondal`    | https://gitlab.com/ModukaMondal                                |
| X / Twitter | `ModukaMondal`    | https://x.com/ModukaMondal                                     |
| Facebook    | `moduka.mondal`   | https://www.facebook.com/moduka.mondal                         |
| Instagram   | `moduka_mondal`   | https://www.instagram.com/moduka_mondal                        |
| Telegram    | `@RullerModuka`   | https://t.me/RullerModuka                                      |
| YouTube     | `UCoqSRaXOVOrTrTglQrrE3IA` | https://www.youtube.com/channel/UCoqSRaXOVOrTrTglQrrE3IA |

---

## Features

### Universal input router (online connected)

Paste any of these into the URL bar and Omni figures out what to do:

- **Video / social platform URLs** - extracted with yt-dlp via the bundled
  Python sidecar (`bin/media_worker/media_worker(.exe)` onedir bundle), then
  muxed with the bundled `ffmpeg`. Hundreds of sites are supported out of the
  box. YouTube `nsig`/player challenges are solved locally by `yt-dlp-ejs` in
  the bundled **QuickJS-ng v0.18.0** runtime (`bin/qjs.exe` on Windows,
  `bin/qjs` on Linux) - no Node/Deno/Bun install is required; a runtime already
  on `PATH` is used as an automatic fallback when present.
- **Direct HTTP/HTTPS file links** - `.zip`, `.rar`, `.7z`, `.iso`, `.exe`,
  `.msi`, `.dmg`, `.deb`, `.rpm`, `.appimage`, `.apk`, `.pdf`, `.bin`, etc.
  Multi-chunk range requests with resumable `.part` segments and SHA-256
  verification of the final joined file.
- **`.torrent` files and `magnet:?` links** - ships a verified **rqbit v9.1.0**
  torrent engine for Windows (`resources/bin/rqbit.exe`) and Linux
  (`resources/bin/rqbit`, amd64), with its Apache-2.0 license in
  `resources/bin/RQbit-LICENSE.txt`; build scripts copy it into `bin/` and
  fail if no backend is bundled. Runtime resolves `bin/rqbit(.exe)` or
  `bin/aria2c(.exe)` first, then `PATH`; the built app logs
  `[torrent] backend = rqbit (...)` at startup. BitTorrent v1, v2 (`btmh`)
  and hybrid magnets are accepted; malformed/truncated `tr=` trackers are
  dropped without failing the job. DHT/PEX/trackers follow
  `engine.torrent_enable_dht`. The TORRENTS panel keeps the idle sidebar clean
  (subtle empty hint only); raw backend/bin diagnostics live in the
  Diagnostics panel's Torrent backend section, and job cards show the resolved
  output path with Open Folder / Copy Path.

### Video quality & format control (every supported site / stream)

- **Qualities:** High quality up to best available (`4K` / `1440p` / `1080p` /
  `720p`) down to low quality (`480p` / `360p` / `240p` / `144p`).
- **FPS preference:** `60fps` when available (toggle in the format modal).
- **Trim:** start/end time in `HH:MM:SS` or seconds - applied via ffmpeg at
  merge time.
- **Containers:** `MP4`, `MKV`, `WEBM`, `MOV`, `AVI` - real progress and real
  error reporting. Omni never reports fake success. `AVI` is never requested
  from a site: the remote stream is staged as `MKV`, verified, then transcoded
  locally by the bundled FFmpeg (`Transcoded via FFmpeg` badge) with an atomic
  `.avi.part` rename; a missing FFmpeg fails fast with `NO_FFMPEG`.

### Audio quality, bitrate & format control

- **Qualities & bitrates:** High quality (`320 kbps`, `256 kbps`,
  audio-only best / lossless) down to low/standard (`192 kbps`, `128 kbps`,
  `96 kbps`, `64 kbps`).
- **Sample rate** options per file.
- **Trim & loudness normalization** (EBU R128 `loudnorm` target -16 LUFS,
  TP -1.5, LRA 11) where supported.
- **Audio formats:** `MP3`, `WAV`, `FLAC`, `M4A` / `AAC`, `OGG` / `OPUS`
  with metadata / cover art embedded when available.

### Queue, recovery & reliability controls

- Real-time progress, speed (B/s), ETA, percent, per-task priority lane
  (`high` / `normal` / `low`) and per-task speed limit (`KB/s`, 0 = unlimited).
- Global scheduler with concurrency cap (`engine.max_concurrent_jobs`),
  priority ordering, global/task token-bucket throttle, exponential retry
  backoff (`engine` retries, `retry_max_attempts`).
- **Reboot-safe journals** in `data/journal/<job_id>.json` (atomic write):
  Pause/Resume/Retry/Update Download Link survive an app restart or power cut.
- **Retry with backoff** for transient HTTP failures; HTTP 401/403/404/410 are
  classified as `EXPIRED_LINK` and offer **Update Link** (probe size,
  ETag/Last-Modified, range support; explicit fresh vs overwrite confirmation
  on mismatch). The same Update Link flow re-runs media jobs with every
  format/quality option preserved and validates replacement magnets.
- **Retry and format-failure transparency:** media transient failures retry
  up to 3 times (2 s / 5 s backoff) with a visible `Retry #n in Xs` chip and
  countdown, then keep an `Attempts: N` chip on the card. Format failures
  (`NO_FORMAT`, `TRANSCODE_FAILED`, `NO_FFMPEG`, `NO_AUDIO`) are distinct from
  network errors and offer a one-click fallback (`Download MP4 instead` /
  `Download MKV instead`, or an audio `MP3`/`M4A` switch) that re-runs the same
  job with the alternate format.
- **Completed & history cards** record the final `output_path`, with
  **Open Folder** (Explorer `explorer.exe /select`, Linux DBus/XDG reveal and
  custom-desktop parent fallback), **Copy Path**, and a History panel.
- **Post-download SHA-256 verification**: corrupt artifacts move to
  `data/quarantine/` and never stay in downloads; optional expected SHA-256
  (from the URL bar) is verified for HTTP, media and magnets.
- Duplicate URL / expected-hash warnings against the journal before queueing.
- **Settings folder picker**: native Browse button (`ipc_pick_folder`),
  **Reset to Portable Default** (`./data/downloads`), relative paths, and
  external drives / mount points (e.g. `D:\Media`, `/mnt/storage/Videos`)
  with same-mount staging for atomic rename and cross-mount copy+fsync.
- **Engine upgrade tools**: FFmpeg one-click presets (remux MP4/MKV, extract
  MP3/WAV/FLAC/AAC, strip metadata, subtitles -> SRT), JSON/YAML config
  profiles (Low-Data / Max-Quality / Seeding, import/export), diagnostics panel
  with live process tree and redacted support-log export, sandboxed temp
  cleanup, and a locale cache engine (`data/locales/`).
- File hash & header inspection (Inspector panel), and `verify-portability`
  that walks the portable tree and reports any stray path or live child PID.
- JSON schemas for journals, config paths and link rebinding live in
  [`schemas/`](./schemas); see [`BUGFIX_REPORT.md`](./BUGFIX_REPORT.md) and
  [`E2E_TEST_MATRIX.md`](./E2E_TEST_MATRIX.md).

### Sleep module

A purely optional, opt-in convenience: arm a cancellable countdown (45 s
default) that flushes `config.json`, `queue.json` and journals atomically and
then performs **sleep**, **hibernate** or **shutdown** (Windows, Linux and
macOS paths in `power.rs`). Triggers: `after_complete`, `on_queue_idle`, or
`manual`. A verified-gate refuses the power action while any completed job
failed post-download verification. Disabled by default, cancellable at any
time, stays awake on failure, and never force power-off.

---

## Architecture

```
+-----------------------------------------------+
|         Tauri v2 main window (Vue 3 UI)       |
|   UrlBar / FormatModal / QueueList /          |
|   TorrentPanel / Inspector / Settings / About |
+----------------------+------------------------+
                       |  IPC (tauri::invoke)
+----------------------v------------------------+
|  Rust backend (src-tauri/src)                 |
|  main.rs   - window + clean_shutdown() hook   |
|  config.rs - portable config.json (atomic)    |
|  router.rs - URL classifier                   |
|  http_dl.rs- multi-chunk HTTP + SHA-256       |
|  torrent.rs- rqbit / aria2c wrapper           |
|  sidecar.rs- media_worker + ffmpeg supervisor |
+-----+---------------------+-------------------+
      | stdin/stdout JSON    | spawn
      v                      v
+-------------------+   +-------------------+
| media_worker(.exe)|   | ffmpeg / ffprobe  |
| yt-dlp + mutagen  |   | (bundled binary)  |
+-------------------+   +-------------------+
```

The frontend never talks to the network directly - all downloads go through
the Rust backend, which either downloads itself (HTTP, torrents) or delegates
to the Python sidecar (media extraction / ffmpeg post-processing).

---

## Repository layout

```
omni-portable-downloader/
├── apps/
│   └── desktop-ui/             # Tauri v2 + Vue 3 + TypeScript frontend
│       ├── src/
│       │   ├── components/     # UrlBar, FormatModal, QueueList, TorrentPanel,
│       │   │                   # Inspector, Settings, AboutModal
│       │   ├── stores/         # Pinia state store synced with Rust IPC
│       │   │   └── queue.ts
│       │   ├── App.vue
│       │   ├── main.ts
│       │   └── styles.css
│       ├── index.html
│       ├── package.json
│       ├── vite.config.ts
│       ├── tsconfig.json
│       └── src-tauri/
│           ├── tauri.conf.json
│           ├── Cargo.toml
│           ├── build.rs
│           └── src/
│               ├── main.rs     # App window + clean exit hook
│               ├── config.rs   # Portable config.json read/write
│               ├── router.rs   # URL classifier
│               ├── http_dl.rs  # Multi-chunk HTTP + resume + SHA-256
│               ├── torrent.rs  # librqbit wrapper
│               └── sidecar.rs  # Spawns & tracks media-worker + ffmpeg
├── workers/
│   └── media-engine/           # Python source for media_worker(.exe)
│       ├── media_worker.py     # JSON-RPC over stdin/stdout
│       ├── inspector.py        # Binary / hex header + SHA-256 inspector
│       ├── media_worker.spec   # PyInstaller spec
│       └── requirements.txt
├── scripts/
│   ├── build-portable.ps1      # Windows x64 full build + ZIP + SHA-256
│   └── build-linux.sh          # Linux x64 build + tar.gz + SHA-256
├── config.example.json
├── version.json
├── README.md
├── PORTABILITY.md
├── CHANGELOG.md
└── LICENSE
```

---

## Building from source

### Prerequisites

- **Rust** toolchain (`rustup`, `stable` default, 1.75+).
- **Node.js** 18+ and **npm**.
- **Python** 3.10+ with `pip`.
- **ffmpeg** and **ffprobe** (`ffmpeg.exe` + `ffprobe.exe` on Windows):
  discovered automatically by `scripts/resolve_ffmpeg.ps1` from
  `apps/desktop-ui/src-tauri/resources/bin/`, project `bin/` or
  `tools/ffmpeg/`, a previous `dist/*/bin/`, `PATH`, WinGet/Scoop/
  Chocolatey install dirs, or the Python `static_ffmpeg` package. You can
  also set `OMNI_FFMPEG_BIN=<folder>` or `OMNI_FFMPEG_ZIP=<local zip>`;
  set `OMNI_FFMPEG_AUTO_DOWNLOAD=1` to opt into fetching the LGPL build
  when nothing is found locally. Files are validated as non-empty PE
  images before bundling; the Windows build fails with the exact target
  paths if none are found.
- On Windows: **WebView2 Runtime** (preinstalled on Win11; bundled installer
  for Win10).
- On Linux: `webkit2gtk-4.1`, `libssl-dev`, `librsvg2-dev`, and the usual Tauri
  Linux prerequisites.

### Bundled runtime components

- **QuickJS-ng v0.18.0** - `resources/bin/qjs.exe` (Windows PE),
  `resources/bin/qjs` (Linux ELF) and `QuickJS-LICENSE.txt` (MIT). Solves
  YouTube `nsig`/player challenges through `yt-dlp-ejs>=0.9.0` with no system
  JS runtime. Build scripts copy `qjs(.exe)` + license into `bin/` and fail if
  `qjs` is missing; `node`/`deno`/`bun` on `PATH` remain automatic fallbacks.
- **rqbit v9.1.0** - `resources/bin/rqbit.exe` (Windows PE),
  `resources/bin/rqbit` (Linux ELF) and `RQbit-LICENSE.txt` (Apache-2.0),
  copied into `bin/`; the build fails if no torrent backend is bundled.
- **yt-dlp + yt-dlp-ejs** - frozen into the PyInstaller onedir worker
  (`bin/media_worker/media_worker(.exe)` + `_internal/`).
- **FFmpeg / FFprobe** - discovered locally and bundled into `bin/`.

### Windows (PowerShell)

```powershell
git clone https://github.com/ModukaMondal/omni-portable-downloader.git
cd omni-portable-downloader
.\scripts\build-portable.ps1
```

Output:
- `dist/OmniPortableDownloader-2.0.0-win-x64/` (the portable folder)
- `dist/OmniPortableDownloader-2.0.0-win-x64.zip` (the redistributable archive)
- `dist/OmniPortableDownloader-2.0.0-win-x64/checksums.sha256`

### Linux (bash)

```bash
git clone https://github.com/ModukaMondal/omni-portable-downloader.git
cd omni-portable-downloader
./scripts/build-linux.sh
```

Output:
- `dist/OmniPortableDownloader-2.0.0-linux-x64/`
- `dist/OmniPortableDownloader-2.0.0-linux-x64.tar.gz`
- `dist/OmniPortableDownloader-2.0.0-linux-x64/checksums.sha256`

### Development mode

```bash
cd apps/desktop-ui
npm install
npm run tauri dev   # via @tauri-apps/cli, or `cargo tauri dev`
```

---

## Antivirus / Bitdefender notes

Freshly built local binaries are unsigned, so heuristic scanners such as
Bitdefender Total Security can flag them or the Rust toolchain. The 2.0.0
rebuild removes the usual PyInstaller triggers: the media worker is an
**onedir** bundle (`bin\media_worker\media_worker.exe` + `_internal\`), UPX is
disabled, and the executable carries a Windows version resource and the app
icon - nothing is packed, obfuscated, or extracted to `%TEMP%` at runtime.
See [`AV-EXCLUSIONS.md`](./AV-EXCLUSIONS.md) for the folder exclusions to add
around the source tree, Cargo `target`, `dist`, the Rust toolchain
(`.rustup` / `.cargo`), pip/PyInstaller caches, and the drop folder, plus
quarantine recovery, verification commands, and optional local-signing notes.

---

## Configuration

`config.json` lives next to the executable. It is created on first launch from
the defaults baked into `config.rs`, and written atomically (temp file ->
rename) on every change so a crash can never corrupt it. See
[`config.example.json`](./config.example.json) for the full schema.

Key fields:

| Field                              | Default                | Notes                                          |
|------------------------------------|------------------------|------------------------------------------------|
| `download_directory`               | `./data/downloads`     | Relative to executable, or absolute drive/mount path (`D:\Media`, `/mnt/storage/Videos`). |
| `locale`                           | `en`                   | Locale cache code (`data/locales/<code>.json`). |
| `active_profile`                   | `custom`               | Last applied profile name.                     |
| `duplicate_warning`                | `true`                 | Warn on duplicate URL / SHA-256 before queueing. |
| `retry_max_attempts`               | `4`                    | Transient HTTP retry attempts (1-10).          |
| `post_download_verify`             | `true`                 | SHA-256 verify every download; quarantine corrupt outputs. |
| `filename_template`                | `{title} [{quality}].{ext}` | Template for output filenames.            |
| `clipboard_watcher`                | `true`                 | Auto-paste-and-go supported URLs.             |
| `default_mode`                     | `video`                | `video` or `audio`.                            |
| `video.container`                  | `mp4`                  | `mp4`/`mkv`/`webm`/`mov`/`avi`.                |
| `video.resolution`                 | `1080`                 | `best`/`1440`/`1080`/`720`/`480`/`360`/`240`/`144`. |
| `video.prefer_60fps`               | `true`                 | Prefer 60 fps streams when available.          |
| `audio.format`                     | `mp3`                  | `mp3`/`wav`/`flac`/`m4a`/`aac`/`ogg`/`opus`.    |
| `audio.bitrate`                    | `320`                  | `320`/`256`/`192`/`128`/`96`/`64` (kbps).      |
| `audio.sample_rate`                | `48000`                | Hz.                                            |
| `audio.normalize_loudness`         | `false`                | EBU R128 `loudnorm`.                           |
| `audio.embed_thumbnail`            | `true`                 | Embed cover art when available.                |
| `engine.max_concurrent_jobs`       | `3`                    | Concurrency cap.                               |
| `engine.http_chunks_per_file`      | `8`                    | Parallel HTTP range chunks.                    |
| `engine.speed_limit_kbps`          | `0`                    | `0` = unlimited.                               |
| `engine.torrent_enable_dht`        | `true`                 | DHT for magnet links.                          |
| `engine.default_priority`          | `normal`               | Default lane: `high`/`normal`/`low`.           |
| `sleep_module.enabled`             | `false`                | Default-off.                                   |
| `sleep_module.countdown_seconds`   | `45`                   | Countdown before the power action.             |
| `sleep_module.trigger`             | `on_queue_idle`        | `after_complete`/`on_queue_idle`/`manual`.     |
| `sleep_module.action`              | `sleep`                | `sleep`/`hibernate`/`shutdown`.                |
| `sleep_module.cancel_on_failure`   | `true`                 | Stay awake if suspend fails.                   |
| `sleep_module.require_all_verified`| `true`                 | Verified-gate: refuse while any completion is unverified. |

---

## Keyboard shortcuts

| Shortcut         | Action                                                  |
|------------------|---------------------------------------------------------|
| `Ctrl+V`         | Paste - if clipboard watcher is on and the clipboard contains a supported URL, it auto-submits. |
| `Enter`          | Submit the URL in the URL bar.                          |
| `Esc`            | Close any open modal (About / Settings / Format).      |

---

## Portability guarantees

See [`PORTABILITY.md`](./PORTABILITY.md) for the full list. In short:

- **Zero** registry writes.
- **Zero** OS scheduled tasks / cron / systemd writers.
- **Zero** orphan / zombie child processes - `clean_shutdown()` runs on
  window-close, tray-quit, SIGINT and SIGTERM, killing every tracked PID.
- All configuration, state, and data live under the executable's directory in
  `./data/{downloads,torrents,logs,tmp,webview,journal,quarantine,profiles,locales,manifests,diagnostics}` + `config.json` + `queue.json`. Downloads may be configured to an external drive/mount while staging stays on that destination's volume when possible.
- `config.json`, `queue.json` and per-job journals in `data/journal/` are
  written with temp-file -> rename atomic flushes.
- The sleep module defaults to disabled, runs a 45 s cancellable countdown,
  flushes atomically before suspend/hibernate/shutdown, gates on verified
  completions, stays awake on failure, and never force power-off.

The `Verify portability` button in the Inspector panel walks the portable tree
at runtime and reports any path that escaped the root or any tracked child PID
still alive.

---

## Legal disclaimer

Omni Portable Downloader is provided for **educational and authorized use
only**. You are responsible for ensuring that your use of this software
complies with all applicable **copyright laws** and the **Terms of Service**
of every website, platform, and content source you download from.

The author and contributors:

- Do **not** host, distribute, or endorse any copyrighted material.
- Do **not** condone piracy or unauthorized downloading of protected works.
- Provide this software "as is" without warranty of any kind, express or
  implied, including but not limited to the warranties of merchantability or
  fitness for a particular purpose.

Downloading content you do not own the rights to, or circumventing digital
rights management, may be illegal in your jurisdiction. **Use at your own
risk.**

If you are unsure whether a particular download is legal in your country,
consult a qualified legal professional before proceeding.

---

Copyright (c) 2026 Moduka Mondal. Released under the [MIT License](./LICENSE).
