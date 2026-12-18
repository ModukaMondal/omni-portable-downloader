// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// Omni Portable Downloader - Pinia queue store.
// Mirrors Rust IPC commands and keeps the live queue + progress in sync
// via Tauri events. MIT licensed.

import { defineStore } from "pinia";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { isPlausibleUrl, normalizeUrl } from "../utils/url";
import { errorInfo, friendlyError } from "../utils/errors";

export type Route = "torrent_or_magnet" | "direct_chunked_http" | "media_platform_extractor";
export type JobState = "queued" | "running" | "paused" | "completed" | "error" | "cancelled";

const JOB_STATES: JobState[] = ["queued", "running", "paused", "completed", "error", "cancelled"];
const ACTIVE_STATES = ["queued", "running", "paused"];

export interface QueueItem {
  id: string;
  url: string;
  route: Route;
  title: string | null;
  state: JobState;
  progress: number;        // 0..1
  downloadedBytes: number;
  totalBytes: number;
  bytesPerSec: number;
  message: string | null;
  errorCode?: string;
  mode: "video" | "audio";
  container?: string;
  resolution?: string;
  prefer60fps?: boolean;
  audioFormat?: string;
  audioBitrate?: string;
  trimStart?: string;
  trimEnd?: string;
  normalizeLoudness?: boolean;
  embedThumbnail?: boolean;
  outPath?: string;
  sha256?: string;
  createdAt: number;
}

export interface AppInfo {
  version: string;
  author: string;
  license: string;
  repo: string;
  handles: Record<string, string>;
}

export const APP_INFO: AppInfo = {
  version: "2.0.0",
  author: "Moduka Mondal",
  license: "MIT",
  repo: "https://github.com/ModukaMondal/omni-portable-downloader",
  handles: {
    GitHub:    "https://github.com/ModukaMondal",
    GitLab:    "https://gitlab.com/ModukaMondal",
    "X / Twitter": "https://x.com/ModukaMondal",
    Facebook:  "https://www.facebook.com/moduka.mondal",
    Instagram: "https://www.instagram.com/moduka_mondal",
    Telegram:  "https://t.me/RullerModuka",
    YouTube:   "https://www.youtube.com/channel/UCoqSRaXOVOrTrTglQrrE3IA",
  },
};

interface QueueStore {
  items: QueueItem[];
  clipboardWatcher: boolean;
  defaultMode: "video" | "audio";
  aboutOpen: boolean;
  settingsOpen: boolean;
  formatModal: { open: boolean; url: string; route: Route | null };
  inspectors: Record<string, any>;
  sleepArmed: boolean;
  sleepRemaining: number | null;
  _unlisteners: UnlistenFn[];
  _restoreLoaded: boolean;
}

function clamp01(value: unknown): number {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return 0;
  return Math.min(1, Math.max(0, n));
}

function toPercentFraction(value: unknown): number {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return 0;
  return clamp01(n / 100);
}

function nonNegative(value: unknown): number {
  const n = typeof value === "number" ? value : Number(value);
  return Number.isFinite(n) && n >= 0 ? n : 0;
}

export const useQueueStore = defineStore("queue", {
  // The generics are intentionally left to inference: passing an explicit
  // `defineStore<"queue", QueueStore>` erases the actions from the store type
  // (it degrades to `Store<"queue", QueueStore, {}, {}>`), which is what made
  // `store.init()` and `store.submitFromUrl()` look undefined in App.vue.
  state: (): QueueStore => ({
    items: [] as QueueItem[],
    clipboardWatcher: true,
    defaultMode: "video",
    aboutOpen: false,
    settingsOpen: false,
    formatModal: { open: false, url: "", route: null as Route | null },
    inspectors: {} as Record<string, any>,
    sleepArmed: false,
    sleepRemaining: null as number | null,
    _unlisteners: [] as UnlistenFn[],
    _restoreLoaded: false,
  }),

  actions: {
    async init() {
      // 1. Pull persisted settings (clipboard watcher toggle + default mode)
      //    so the UI matches config.json from the first paint.
      await this.loadConfig();

      // 2. Restore the previous queue snapshot from disk (best-effort).
      await this.restoreSnapshot();

      // 3. Subscribe to all progress events emitted by the Rust backend.
      const subs: Array<[string, (e: any) => void]> = [
        ["http://progress", (e) => this.applyProgress(e.payload)],
        ["media://progress", (e) => this.applyMediaProgress(e.payload)],
        ["torrent://progress", (e) => this.applyTorrent(e.payload)],
        ["sleep://tick", (e) => { this.sleepRemaining = e.payload.remaining; this.sleepArmed = true; }],
        ["sleep://cancelled", () => { this.sleepArmed = false; this.sleepRemaining = null; }],
        ["sleep://suspending", () => { this.sleepArmed = false; }],
        ["sleep://error", () => { this.sleepArmed = false; this.sleepRemaining = null; }],
      ];
      for (const [evt, cb] of subs) {
        const un = await listen(evt, cb);
        this._unlisteners.push(un);
      }

      // 4. Persist the queue snapshot whenever it changes (debounced).
      let saveTimer: any = null;
      this.$subscribe((_mut, state) => {
        if (saveTimer) clearTimeout(saveTimer);
        saveTimer = setTimeout(() => {
          this.persistSnapshot().catch(() => {});
        }, 500);
      });
    },

    dispose() {
      this._unlisteners.forEach((fn) => fn());
      this._unlisteners = [];
    },

    // ----- config --------------------------------------------------------

    async loadConfig() {
      try {
        const cfg = await invoke<any>("ipc_get_config");
        this.applyConfig(cfg);
      } catch {
        // Compiled-in defaults stay active when config is unreadable.
      }
    },

    applyConfig(cfg: any) {
      if (!cfg || typeof cfg !== "object") return;
      if (typeof cfg.clipboard_watcher === "boolean") {
        this.clipboardWatcher = cfg.clipboard_watcher;
      }
      if (cfg.default_mode === "video" || cfg.default_mode === "audio") {
        this.defaultMode = cfg.default_mode;
      }
    },

    // ----- snapshot persistence -------------------------------------------

    async persistSnapshot() {
      // Only persist non-temporary fields so a crashed item doesn't get
      // stuck in "running" forever on next launch.
      const snapshot = this.items.map((i) => ({
        id: i.id,
        url: i.url,
        route: i.route,
        title: i.title,
        state: i.state === "running" ? "paused" : i.state,
        progress: i.progress,
        downloadedBytes: i.downloadedBytes,
        totalBytes: i.totalBytes,
        mode: i.mode,
        container: i.container,
        resolution: i.resolution,
        prefer60fps: i.prefer60fps,
        audioFormat: i.audioFormat,
        audioBitrate: i.audioBitrate,
        trimStart: i.trimStart,
        trimEnd: i.trimEnd,
        normalizeLoudness: i.normalizeLoudness,
        embedThumbnail: i.embedThumbnail,
        outPath: i.outPath,
        sha256: i.sha256,
        createdAt: i.createdAt,
      }));
      try {
        await invoke("ipc_save_queue_snapshot", { items: snapshot });
      } catch {
        // Not fatal - the app still works without persistence.
      }
    },

    async restoreSnapshot() {
      if (this._restoreLoaded) return;
      this._restoreLoaded = true;
      try {
        const snap = await invoke<any[]>("ipc_load_queue_snapshot");
        if (Array.isArray(snap) && snap.length > 0) {
          this.items = snap
            .map((s) => {
              const state = JOB_STATES.includes(s.state) ? (s.state as JobState) : "paused";
              return {
                id: s.id,
                url: normalizeUrl(s.url ?? ""),
                route: s.route,
                title: s.title ?? null,
                state,
                progress: clamp01(s.progress ?? 0),
                downloadedBytes: nonNegative(s.downloadedBytes),
                totalBytes: nonNegative(s.totalBytes),
                bytesPerSec: 0,
                message: null as string | null,
                mode: s.mode === "audio" ? ("audio" as const) : ("video" as const),
                container: s.container,
                resolution: s.resolution,
                prefer60fps: s.prefer60fps,
                audioFormat: s.audioFormat,
                audioBitrate: s.audioBitrate,
                trimStart: s.trimStart,
                trimEnd: s.trimEnd,
                normalizeLoudness: s.normalizeLoudness,
                embedThumbnail: s.embedThumbnail,
                outPath: s.outPath,
                sha256: s.sha256,
                createdAt: s.createdAt ?? Date.now(),
              };
            })
            .filter((i) => i.url.length > 0);
        }
      } catch {
        // ignore - fresh install
      }
    },

    // ----- routing --------------------------------------------------------

    async classify(url: string): Promise<Route> {
      const clean = normalizeUrl(url);
      const r = await invoke<{ route: Route; normalized_url: string; reason: string }>("ipc_classify_url", { url: clean });
      if (r.route === "torrent_or_magnet" || r.route === "direct_chunked_http" || r.route === "media_platform_extractor") {
        return r.route;
      }
      return "media_platform_extractor";
    },

    async submitFromUrl(url: string) {
      const clean = normalizeUrl(url);
      if (!clean || !isPlausibleUrl(clean)) return;
      let route: Route;
      try {
        route = await this.classify(clean);
      } catch (e) {
        // Surface routing failures on a retryable card instead of letting the
        // promise rejection vanish silently.
        const info = errorInfo(e);
        const id = `q-${Date.now()}-${Math.floor(Math.random() * 9999)}`;
        this.items.unshift({
          id,
          url: clean,
          route: "direct_chunked_http",
          title: clean,
          state: "error",
          progress: 0,
          downloadedBytes: 0,
          totalBytes: 0,
          bytesPerSec: 0,
          message: `Could not classify URL: ${friendlyError(e)}`,
          errorCode: info.code,
          mode: this.defaultMode,
          createdAt: Date.now(),
        });
        return;
      }
      if (route === "media_platform_extractor") {
        this.formatModal = { open: true, url: clean, route };
        return;
      }
      // Never queue the same direct/torrent URL twice while it is active.
      if (this.items.some((i) => i.url === clean && ACTIVE_STATES.includes(i.state))) {
        return;
      }
      const id = `q-${Date.now()}-${Math.floor(Math.random() * 9999)}`;
      const item: QueueItem = {
        id,
        url: clean,
        route,
        title: clean,
        state: "queued",
        progress: 0,
        downloadedBytes: 0,
        totalBytes: 0,
        bytesPerSec: 0,
        message: null,
        mode: this.defaultMode,
        createdAt: Date.now(),
      };
      this.items.unshift(item);
      if (route === "torrent_or_magnet") {
        await this.startTorrent(id, clean);
      } else {
        await this.startHttp(id, clean);
      }
    },

    // ----- HTTP -----------------------------------------------------------

    async startHttp(id: string, url: string, opts?: any) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
      item.progress = 0;
      item.bytesPerSec = 0;
      try {
        const result = await invoke<{
          job_id: string;
          path: string;
          sha256: string;
          bytes: number;
          verified: boolean;
        }>("ipc_http_download", {
          req: {
            job_id: id,
            url,
            output_filename: opts?.filename || filenameFromUrl(url),
            expected_sha256: opts?.expectedSha256 || null,
            chunks: opts?.chunks || null,
            speed_limit_kbps: opts?.speedLimitKbps || null,
          },
        });
        item.outPath = result.path;
        item.sha256 = result.sha256;
        item.downloadedBytes = nonNegative(result.bytes);
        item.totalBytes = nonNegative(result.bytes);
        item.progress = 1;
        item.bytesPerSec = 0;
        if (result.verified) {
          item.state = "completed";
          item.message = null;
          item.errorCode = undefined;
          const derived = filenameFromUrl(url);
          if (!item.title || item.title === item.url) item.title = derived;
        } else {
          item.state = "error";
          item.message = "SHA-256 mismatch - the downloaded file does not match the expected checksum.";
          item.errorCode = "CHECKSUM_MISMATCH";
        }
      } catch (e: any) {
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
      }
    },

    async pauseHttp(id: string) {
      try { await invoke("ipc_http_pause", { jobId: id }); } catch { /* job already finished */ }
    },
    async resumeHttp(id: string) {
      try { await invoke("ipc_http_resume", { jobId: id }); } catch { /* job already finished */ }
    },
    async cancelHttp(id: string) {
      try { await invoke("ipc_http_cancel", { jobId: id }); } catch { /* job already finished */ }
    },

    // ----- Torrent --------------------------------------------------------

    async startTorrent(id: string, source: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
      item.progress = 0;
      item.bytesPerSec = 0;
      try {
        // Pass our queue id so torrent://progress events match this card.
        const job = await invoke<any>("ipc_torrent_add", { source, jobId: id });
        if (job && job.state === "error") {
          item.state = "error";
          const info = errorInfo(job.message || "torrent backend failed to start");
          item.message = info.message;
          item.errorCode = info.code;
        }
      } catch (e: any) {
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
      }
    },
    async pauseTorrent(id: string) {
      try { await invoke("ipc_torrent_pause", { id }); } catch (e) { this.noteControlError(id, e); }
    },
    async resumeTorrent(id: string) {
      try { await invoke("ipc_torrent_resume", { id }); } catch (e) { this.noteControlError(id, e); }
    },
    async cancelTorrent(id: string) {
      try { await invoke("ipc_torrent_cancel", { id }); } catch (e) { this.noteControlError(id, e); }
    },

    noteControlError(id: string, e: unknown) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      const info = errorInfo(e);
      item.message = info.message;
      item.errorCode = info.code;
    },

    // ----- Media ----------------------------------------------------------

    async submitMedia(url: string, params: {
      mode: "video" | "audio";
      container?: string;
      resolution?: string;
      prefer60fps?: boolean;
      audioFormat?: string;
      audioBitrate?: string;
      trimStart?: string;
      trimEnd?: string;
      normalizeLoudness?: boolean;
      embedThumbnail?: boolean;
    }): Promise<string | undefined> {
      const clean = normalizeUrl(url);
      if (!clean || !isPlausibleUrl(clean)) return undefined;
      // Skip an identical active media job (same URL + same options).
      if (
        this.items.some(
          (i) =>
            i.route === "media_platform_extractor" &&
            i.url === clean &&
            ACTIVE_STATES.includes(i.state) &&
            i.mode === params.mode &&
            (i.container ?? "") === (params.container ?? "") &&
            (i.resolution ?? "") === (params.resolution ?? "") &&
            (i.audioFormat ?? "") === (params.audioFormat ?? ""),
        )
      ) {
        return undefined;
      }
      const id = `q-${Date.now()}-${Math.floor(Math.random() * 9999)}`;
      const item: QueueItem = {
        id,
        url: clean,
        route: "media_platform_extractor",
        title: null,
        state: "running",
        progress: 0,
        downloadedBytes: 0,
        totalBytes: 0,
        bytesPerSec: 0,
        message: null,
        mode: params.mode,
        container: params.container,
        resolution: params.resolution,
        prefer60fps: params.prefer60fps,
        audioFormat: params.audioFormat,
        audioBitrate: params.audioBitrate,
        trimStart: params.trimStart,
        trimEnd: params.trimEnd,
        normalizeLoudness: params.normalizeLoudness,
        embedThumbnail: params.embedThumbnail,
        createdAt: Date.now(),
      };
      this.items.unshift(item);
      await this.runMediaDownload(item);
      return id;
    },

    async runMediaDownload(item: QueueItem) {
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
      item.bytesPerSec = 0;
      try {
        const res = await invoke<{
          status: string;
          job_id: string | null;
          title: string | null;
          path: string | null;
          message: string | null;
        }>("ipc_media_download", {
          req: {
            job_id: item.id,
            url: item.url,
            mode: item.mode,
            container: item.container ?? null,
            resolution: item.resolution ?? null,
            prefer_60fps: item.prefer60fps ?? null,
            audio_format: item.audioFormat ?? null,
            audio_bitrate: item.audioBitrate ?? null,
            trim_start: item.trimStart ?? null,
            trim_end: item.trimEnd ?? null,
            normalize_loudness: item.normalizeLoudness ?? null,
            embed_thumbnail: item.embedThumbnail ?? null,
          },
        });
        const ok = res.status === "completed" && typeof res.path === "string" && res.path.length > 0;
        if (res.title) item.title = res.title;
        if (res.path) item.outPath = res.path;
        if ((item.state as string) === "completed" && ok) {
          // Terminal media://progress event already flipped the card; keep
          // the authoritative output path from the invoke result.
          item.outPath = res.path ?? item.outPath;
          item.message = null;
          item.errorCode = undefined;
          return;
        }
        if (ok) {
          item.state = "completed";
          item.progress = 1;
          item.message = null;
          item.errorCode = undefined;
          item.bytesPerSec = 0;
          if (item.totalBytes <= 0) item.totalBytes = item.downloadedBytes;
          if (item.downloadedBytes <= 0) item.downloadedBytes = item.totalBytes;
          return;
        }
        if (res.status === "cancelled") {
          item.state = "cancelled";
          item.message = res.message || "cancelled by user";
          item.bytesPerSec = 0;
          return;
        }
        const rawMsg =
          res.message ||
          (res.status === "completed"
            ? "completed without an output file path"
            : "media download failed");
        const info = errorInfo(rawMsg);
        item.state = "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
      } catch (e: any) {
        // A media://progress event can complete the item while the invoke is
        // still unwinding; re-read through the widened state type.
        if ((item.state as string) === "completed") return;
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
      }
    },
    async pauseMedia(id: string) {
      try { await invoke("ipc_media_pause", { jobId: id }); } catch { /* job already finished */ }
    },
    async resumeMedia(id: string) {
      try { await invoke("ipc_media_resume", { jobId: id }); } catch { /* job already finished */ }
    },
    async cancelMedia(id: string) {
      try { await invoke("ipc_media_cancel", { jobId: id }); } catch { /* job already finished */ }
    },

    // ----- progress application ------------------------------------------

    applyProgress(p: any) {
      const item = this.items.find((i) => i.id === p?.job_id);
      if (!item) return;
      if (item.state === "completed") return;
      item.downloadedBytes = nonNegative(p.downloaded_bytes);
      item.totalBytes = nonNegative(p.total_bytes);
      item.bytesPerSec = nonNegative(p.bytes_per_sec);
      item.progress = toPercentFraction(p.percent);
      const state = String(p.state || "");
      if (JOB_STATES.includes(state as JobState)) item.state = state as JobState;
      if (state === "completed") {
        item.progress = 1;
        item.bytesPerSec = 0;
        item.message = null;
        item.errorCode = undefined;
      } else if (p.message) {
        if (state === "error") {
          const info = errorInfo(p.message);
          item.message = info.message;
          item.errorCode = info.code;
        } else {
          item.message = String(p.message);
        }
      }
      if (state === "error" || state === "cancelled") item.bytesPerSec = 0;
    },

    applyMediaProgress(p: any) {
      // Match by job_id when present; otherwise match the most recent
      // running media item.
      let item = p?.job_id ? this.items.find((i) => i.id === p.job_id) : null;
      if (!item) {
        item = this.items.find(
          (i) => i.route === "media_platform_extractor" && i.state === "running",
        );
      }
      if (!item) return;
      if (item.state === "completed") return;
      item.downloadedBytes = nonNegative(p.downloaded_bytes ?? 0);
      item.totalBytes = nonNegative(p.total_bytes ?? 0);
      item.bytesPerSec = nonNegative(p.bytes_per_sec ?? 0);
      item.progress = toPercentFraction(p.percent ?? 0);
      if (p.title) item.title = p.title;
      const pstate = String(p.state || "");
      if (pstate === "cancelled") {
        item.state = "cancelled";
        item.message = p.message || "cancelled by user";
        item.bytesPerSec = 0;
        return;
      }
      if (pstate === "error") {
        const info = errorInfo(p.message || "media download failed");
        item.state = "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
        return;
      }
      if (pstate === "paused") {
        item.state = "paused";
        if (p.message) item.message = String(p.message);
        return;
      }
      if (pstate === "running" && item.state === "paused") {
        item.state = "running";
        item.message = null;
      }
      // Terminal event emitted after the worker moved the file into
      // data/downloads: flip the card to completed immediately so it can
      // never stay stuck on "Post-processing (MoveFiles)...".
      const hasPath = typeof p.path === "string" && p.path.length > 0;
      if (p.state === "completed" || (hasPath && (p.percent ?? 0) >= 100)) {
        item.state = "completed";
        item.progress = 1;
        item.message = null;
        item.errorCode = undefined;
        item.bytesPerSec = 0;
        if (hasPath) item.outPath = p.path;
        if (item.totalBytes <= 0) item.totalBytes = item.downloadedBytes;
        if (item.downloadedBytes <= 0) item.downloadedBytes = item.totalBytes;
        return;
      }
      if (p.message) item.message = String(p.message);
    },

    applyTorrent(p: any) {
      const state = String(p?.state || "");
      const progress = clamp01(p?.progress);
      const downloaded = nonNegative(p?.downloaded_bytes);
      const total = nonNegative(p?.total_bytes);
      const speed = nonNegative(p?.down_speed);
      const msg = p?.message ? String(p.message) : null;

      const applyTo = (item: QueueItem) => {
        if (item.state === "completed" && state !== "completed") return;
        if (total > 0) item.totalBytes = total;
        if (downloaded > 0 || state === "completed") item.downloadedBytes = downloaded;
        else if (item.totalBytes > 0) item.downloadedBytes = Math.floor(item.totalBytes * progress);
        item.bytesPerSec = state === "completed" || state === "error" || state === "cancelled" ? 0 : speed;
        item.progress = state === "completed" ? 1 : progress;
        if (state === "completed") {
          item.state = "completed";
          item.message = null;
          item.errorCode = undefined;
          item.bytesPerSec = 0;
          if (item.totalBytes > 0) item.downloadedBytes = item.totalBytes;
          return;
        }
        if (state === "error") {
          const info = errorInfo(msg || "torrent backend failed");
          item.state = "error";
          item.message = info.message;
          item.errorCode = info.code;
          return;
        }
        if (state === "cancelled") {
          item.state = "cancelled";
          item.message = msg || "cancelled by user";
          item.bytesPerSec = 0;
          return;
        }
        if (state === "paused") {
          if (item.state !== "cancelled") item.state = "paused";
          if (msg) item.message = msg;
          return;
        }
        if (state === "running") {
          if (item.state === "running" || item.state === "paused" || item.state === "queued") {
            item.state = "running";
            item.message = msg;
          }
          return;
        }
        if (msg) item.message = msg;
      };

      const item = this.items.find((i) => i.id === p?.id);
      if (item) {
        applyTo(item);
        return;
      }
      // Fall back to an active torrent card when the backend used its own id.
      const candidate = this.items.find(
        (i) => i.route === "torrent_or_magnet" && ACTIVE_STATES.includes(i.state),
      );
      if (candidate) applyTo(candidate);
    },

    // ----- generic actions ------------------------------------------------

    pause(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item || item.state !== "running") return;
      item.state = "paused";
      if (item.route === "direct_chunked_http") this.pauseHttp(id);
      else if (item.route === "media_platform_extractor") this.pauseMedia(id);
      else if (item.route === "torrent_or_magnet") this.pauseTorrent(id);
    },

    resume(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item || item.state !== "paused") return;
      item.state = "running";
      item.message = null;
      if (item.route === "direct_chunked_http") this.resumeHttp(id);
      else if (item.route === "media_platform_extractor") this.resumeMedia(id);
      else if (item.route === "torrent_or_magnet") this.resumeTorrent(id);
    },

    cancel(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      const active = ACTIVE_STATES.includes(item.state);
      item.state = "cancelled";
      item.bytesPerSec = 0;
      if (!active) return;
      if (item.route === "direct_chunked_http") this.cancelHttp(id);
      else if (item.route === "media_platform_extractor") this.cancelMedia(id);
      else if (item.route === "torrent_or_magnet") this.cancelTorrent(id);
    },

    async retry(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      if (ACTIVE_STATES.includes(item.state)) return;
      item.url = normalizeUrl(item.url);
      if (!item.url || !isPlausibleUrl(item.url)) {
        item.state = "error";
        item.message = "Invalid URL";
        item.errorCode = "BAD_URL";
        return;
      }
      item.state = "queued";
      item.message = null;
      item.errorCode = undefined;
      item.progress = 0;
      item.downloadedBytes = 0;
      item.totalBytes = 0;
      item.bytesPerSec = 0;
      item.outPath = undefined;
      item.sha256 = undefined;
      if (item.route === "torrent_or_magnet") {
        await this.startTorrent(id, item.url);
      } else if (item.route === "media_platform_extractor") {
        // Re-run in place with the stored format options - no duplicate card
        // and no FormatModal round-trip.
        await this.runMediaDownload(item);
      } else {
        await this.startHttp(id, item.url);
      }
    },

    remove(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (item && ACTIVE_STATES.includes(item.state)) {
        // Stop backend work before dropping the card so the child process,
        // partial chunks and torrent peers don't continue invisibly.
        if (item.route === "direct_chunked_http") this.cancelHttp(id);
        else if (item.route === "media_platform_extractor") this.cancelMedia(id);
        else if (item.route === "torrent_or_magnet") this.cancelTorrent(id);
      }
      this.items = this.items.filter((i) => i.id !== id);
    },

    async verifyPortability() {
      return await invoke("ipc_verify_portability");
    },

    async armSleep(countdown?: number) {
      await invoke("ipc_sleep_module_arm", { countdown: countdown ?? null });
      this.sleepArmed = true;
    },

    async cancelSleep() {
      await invoke("ipc_sleep_module_cancel");
      this.sleepArmed = false;
      this.sleepRemaining = null;
    },
  },
});

function filenameFromUrl(url: string): string {
  try {
    const u = new URL(url);
    const last = u.pathname.split("/").filter(Boolean).pop();
    return last || "download.bin";
  } catch {
    return `download-${Date.now()}.bin`;
  }
}
