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
export type JobState =
  | "queued"
  | "running"
  | "paused"
  | "retrying"
  | "completed"
  | "error"
  | "cancelled";

const JOB_STATES: JobState[] = [
  "queued",
  "running",
  "paused",
  "retrying",
  "completed",
  "error",
  "cancelled",
];
const ACTIVE_STATES: JobState[] = ["queued", "running", "paused", "retrying"];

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
  verified?: boolean;
  quarantinedPath?: string;
  expectedSha256?: string;
  priority?: "high" | "normal" | "low";
  speedLimitKbps?: number | null;
  attempt?: number;
  retryAt?: number | null;
  createdAt: number;
}

export interface DuplicatePrompt {
  open: boolean;
  url: string;
  kind: Route;
  opts: SubmitOptions | null;
  jobId: string | null;
  reason: string;
}

export interface SubmitOptions {
  priority?: "high" | "normal" | "low";
  speedLimitKbps?: number | null;
  expectedSha256?: string;
  filename?: string;
  chunks?: number;
}

export interface UpdateLinkModalState {
  open: boolean;
  jobId: string;
  route: Route | null;
  url: string;
  newUrl: string;
  probe: any | null;
  busy: boolean;
  error: string | null;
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
    Telegram:  "https://t.me/RulerModuka",
    YouTube:   "https://www.youtube.com/channel/UCoqSRaXOVOrTrTglQrrE3IA",
  },
};

interface QueueStore {
  items: QueueItem[];
  history: any[];
  config: any;
  clipboardWatcher: boolean;
  defaultMode: "video" | "audio";
  aboutOpen: boolean;
  settingsOpen: boolean;
  formatModal: { open: boolean; url: string; route: Route | null };
  inspectors: Record<string, any>;
  sleepArmed: boolean;
  sleepRemaining: number | null;
  duplicatePrompt: DuplicatePrompt;
  updateLinkModal: UpdateLinkModalState;
  locale: string;
  localeMessages: Record<string, string>;
  _unlisteners: UnlistenFn[];
  _restoreLoaded: boolean;
  _initialized: boolean;
}

let snapshotUnsub: (() => void) | null = null;
let snapshotSaveTimer: ReturnType<typeof setTimeout> | null = null;
let sleepEventBusy = false;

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

function sortJournals(list: any[]): any[] {
  return list.slice().sort((a, b) => nonNegative(b?.updated_at) - nonNegative(a?.updated_at));
}

export const useQueueStore = defineStore("queue", {
  // The generics are intentionally left to inference: passing an explicit
  // `defineStore<"queue", QueueStore>` erases the actions from the store type
  // (it degrades to `Store<"queue", QueueStore, {}, {}>`), which is what made
  // `store.init()` and `store.submitFromUrl()` look undefined in App.vue.
  state: (): QueueStore => ({
    items: [] as QueueItem[],
    history: [] as any[],
    config: null as any,
    clipboardWatcher: true,
    defaultMode: "video",
    aboutOpen: false,
    settingsOpen: false,
    formatModal: { open: false, url: "", route: null as Route | null },
    inspectors: {} as Record<string, any>,
    sleepArmed: false,
    sleepRemaining: null as number | null,
    duplicatePrompt: {
      open: false,
      url: "",
      kind: "direct_chunked_http",
      opts: null,
      jobId: null,
      reason: "",
    } as DuplicatePrompt,
    updateLinkModal: {
      open: false,
      jobId: "",
      route: null,
      url: "",
      newUrl: "",
      probe: null,
      busy: false,
      error: null,
    } as UpdateLinkModalState,
    locale: "en",
    localeMessages: {} as Record<string, string>,
    _unlisteners: [] as UnlistenFn[],
    _restoreLoaded: false,
    _initialized: false,
  }),

  actions: {
    async init() {
      if (this._initialized) return;
      this._initialized = true;
      // 1. Pull persisted settings (clipboard watcher toggle + default mode)
      //    so the UI matches config.json from the first paint.
      await this.loadConfig();

      // 2. Restore the previous queue snapshot from disk (best-effort) and
      //    merge per-job journals so paused/completed state survives a reboot.
      await this.restoreSnapshot();
      await this.refreshHistory();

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

      // 4. Persist the queue snapshot whenever it changes (debounced). The
      //    unsubscribe handle is stored so dispose()/remount cannot leak it.
      if (snapshotSaveTimer) clearTimeout(snapshotSaveTimer);
      snapshotUnsub = this.$subscribe((_mut, state) => {
        const items = state.items;
        if (snapshotSaveTimer) clearTimeout(snapshotSaveTimer);
        snapshotSaveTimer = setTimeout(() => {
          void this.persistSnapshot(items).catch(() => {});
        }, 500);
      });

      await this.loadLocale(this.config?.locale);
    },

    dispose() {
      this._unlisteners.forEach((fn) => fn());
      this._unlisteners = [];
      if (snapshotUnsub) {
        snapshotUnsub();
        snapshotUnsub = null;
      }
      if (snapshotSaveTimer) {
        clearTimeout(snapshotSaveTimer);
        snapshotSaveTimer = null;
      }
      this._initialized = false;
      this._restoreLoaded = false;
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
      this.config = cfg;
      if (typeof cfg.clipboard_watcher === "boolean") {
        this.clipboardWatcher = cfg.clipboard_watcher;
      }
      if (cfg.default_mode === "video" || cfg.default_mode === "audio") {
        this.defaultMode = cfg.default_mode;
      }
    },

    async setDefaultMode(mode: "video" | "audio") {
      this.defaultMode = mode;
      try {
        const cfg = await invoke<any>("ipc_set_config", { patch: { default_mode: mode } });
        this.applyConfig(cfg);
      } catch {
        // Setting stays in memory even if the config write failed.
      }
    },

    async loadLocale(locale?: string) {
      const want = (locale || this.config?.locale || "en").trim() || "en";
      try {
        const r = await invoke<any>("ipc_locale_get", { locale: want });
        this.locale = String(r?.locale || want);
        this.localeMessages = (r?.messages && typeof r.messages === "object" ? r.messages : {}) as Record<string, string>;
      } catch {
        this.locale = want;
        this.localeMessages = {};
      }
    },

    t(key: string, fallback: string): string {
      const v = this.localeMessages?.[key];
      return typeof v === "string" && v.length > 0 ? v : fallback;
    },

    // ----- snapshot persistence -------------------------------------------

    async persistSnapshot(itemsArg?: QueueItem[]) {
      const items = itemsArg ?? this.items;
      // Only persist non-temporary fields so a crashed item doesn't get
      // stuck in "running" forever on next launch.
      const snapshot = items.map((i) => ({
        id: i.id,
        url: i.url,
        route: i.route,
        title: i.title,
        state: i.state === "running" || i.state === "retrying" ? "paused" : i.state,
        progress: i.progress,
        downloadedBytes: i.downloadedBytes,
        totalBytes: i.totalBytes,
        message: i.message,
        errorCode: i.errorCode,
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
        verified: i.verified,
        quarantinedPath: i.quarantinedPath,
        expectedSha256: i.expectedSha256,
        priority: i.priority,
        speedLimitKbps: i.speedLimitKbps,
        attempt: i.attempt,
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
              let state: JobState = JOB_STATES.includes(s.state) ? (s.state as JobState) : "paused";
              // Anything that was mid-flight when the app died comes back
              // paused so Resume can pick it up from the journal.
              if (state === "running" || state === "queued" || state === "retrying") state = "paused";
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
                message: (s.message as string | null) ?? null,
                errorCode: s.errorCode,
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
                verified: typeof s.verified === "boolean" ? s.verified : undefined,
                quarantinedPath: s.quarantinedPath,
                expectedSha256: s.expectedSha256,
                priority: ["high", "normal", "low"].includes(s.priority) ? s.priority : undefined,
                speedLimitKbps: s.speedLimitKbps ?? undefined,
                attempt: nonNegative(s.attempt),
                retryAt: null,
                createdAt: s.createdAt ?? Date.now(),
              } as QueueItem;
            })
            .filter((i) => i.url.length > 0);
        }
      } catch {
        // ignore - fresh install
      }
      await this.mergeJournalState();
    },

    /// Merge per-job journal state onto restored cards so a paused or
    /// completed job keeps its real state/path after an app restart.
    async mergeJournalState() {
      let journals: any[] = [];
      try {
        journals = await invoke<any[]>("ipc_journal_list");
      } catch {
        return;
      }
      if (!Array.isArray(journals)) return;
      this.history = sortJournals(journals);
      const byId = new Map<string, any>();
      for (const j of journals) {
        if (j && typeof j.job_id === "string") byId.set(j.job_id, j);
      }
      for (const item of this.items) {
        const j = byId.get(item.id);
        if (!j) continue;
        const js = String(j.state || "");
        if (js === "completed") {
          item.state = "completed";
          item.progress = 1;
          item.bytesPerSec = 0;
          item.message = null;
          item.errorCode = undefined;
          if (j.output_path) item.outPath = j.output_path;
          if (j.sha256) item.sha256 = j.sha256;
          if (typeof j.verified === "boolean") item.verified = j.verified;
          if (nonNegative(j.total_bytes) > 0) {
            item.totalBytes = nonNegative(j.total_bytes);
            item.downloadedBytes = item.totalBytes;
          }
        } else if (js === "error") {
          const info = errorInfo(j.message || j.error_code || "download failed");
          item.state = "error";
          item.message = info.message;
          item.errorCode = j.error_code || info.code;
          item.bytesPerSec = 0;
          if (j.quarantined_path) item.quarantinedPath = j.quarantined_path;
          if (typeof j.verified === "boolean") item.verified = j.verified;
        } else if (js === "cancelled") {
          item.state = "cancelled";
          item.message = j.message || "cancelled by user";
        } else if (js === "paused") {
          item.state = "paused";
          item.message = j.message || "paused by user";
        } else if (js === "retrying") {
          item.state = "retrying";
          item.message = j.message || "retrying";
          item.attempt = nonNegative(j.attempt);
        } else if (js === "completed") {
          // handled above
        }
        if (j.speed_limit_kbps != null) item.speedLimitKbps = nonNegative(j.speed_limit_kbps);
        if (j.priority) item.priority = j.priority;
        if (j.attempt != null) item.attempt = nonNegative(j.attempt);
        if (nonNegative(j.downloaded_bytes) > item.downloadedBytes) {
          item.downloadedBytes = nonNegative(j.downloaded_bytes);
        }
        if (nonNegative(j.total_bytes) > 0 && item.totalBytes <= 0) {
          item.totalBytes = nonNegative(j.total_bytes);
        }
      }
    },

    async refreshHistory() {
      try {
        const list = await invoke<any[]>("ipc_journal_list");
        this.history = Array.isArray(list) ? sortJournals(list) : [];
      } catch {
        // History is read-only sugar; the queue keeps working without it.
      }
    },

    async clearHistory(jobId: string) {
      try {
        await invoke("ipc_journal_clear", { jobId });
      } catch {
        // ignore
      }
      await this.refreshHistory();
    },

    // ----- reveal / clipboard helpers --------------------------------------

    async openFolder(pathOrItem: string | QueueItem | null | undefined) {
      const p = typeof pathOrItem === "string"
        ? pathOrItem
        : (pathOrItem?.outPath ?? "");
      const clean = (p || "").trim();
      if (!clean) {
        return { ok: false, message: "No output path recorded for this job." } as any;
      }
      try {
        return await invoke<any>("ipc_reveal_path", { path: clean });
      } catch (e) {
        return { ok: false, message: friendlyError(e) } as any;
      }
    },

    async copyPath(pathOrItem: string | QueueItem | null | undefined): Promise<boolean> {
      const p = typeof pathOrItem === "string" ? pathOrItem : (pathOrItem?.outPath ?? "");
      const clean = (p || "").trim();
      if (!clean) return false;
      try {
        const clip = await import("@tauri-apps/plugin-clipboard-manager");
        await clip.writeText(clean);
        return true;
      } catch {
        // fall through to the web clipboard API
      }
      try {
        if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(clean);
          return true;
        }
      } catch {
        // unavailable in this webview
      }
      return false;
    },

    // ----- sleep / event plumbing ------------------------------------------

    async notifySleepEvent(event: string) {
      if (sleepEventBusy) return;
      sleepEventBusy = true;
      try {
        await invoke("ipc_sleep_module_on_event", { event });
      } catch {
        // Older builds without the sleep-module IPC stay functional.
      } finally {
        sleepEventBusy = false;
      }
    },

    maybeNotifyQueueIdle() {
      const active = this.items.some((i) => ACTIVE_STATES.includes(i.state));
      if (!active) void this.notifySleepEvent("queue_idle");
    },

    noteTerminal(state: string) {
      void this.refreshHistory();
      if (state === "completed") void this.notifySleepEvent("completed");
      this.maybeNotifyQueueIdle();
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

    async submitFromUrl(url: string, opts?: SubmitOptions) {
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
      // Duplicate URL / expected-hash warning against existing journal entries.
      try {
        const dup = await invoke<any>("ipc_find_duplicate", {
          url: clean,
          expectedSha256: opts?.expectedSha256 ?? null,
          ignoreJobId: null,
        });
        if (dup && (dup.job_id || dup.reason)) {
          this.duplicatePrompt = {
            open: true,
            url: clean,
            kind: route,
            opts: opts ?? null,
            jobId: dup.job_id ?? null,
            reason: String(dup.reason ?? "duplicate"),
          };
          return;
        }
      } catch {
        // Duplicate check is advisory; queueing continues if it is unavailable.
      }
      await this.queueFresh(clean, route, opts);
    },

    async confirmDuplicate() {
      const p = this.duplicatePrompt;
      this.duplicatePrompt = { open: false, url: "", kind: "direct_chunked_http", opts: null, jobId: null, reason: "" };
      if (!p.open || !p.url) return;
      await this.queueFresh(p.url, p.kind, p.opts ?? undefined);
    },

    cancelDuplicate() {
      this.duplicatePrompt = { open: false, url: "", kind: "direct_chunked_http", opts: null, jobId: null, reason: "" };
    },

    async queueFresh(url: string, route: Route, opts?: SubmitOptions) {
      const id = `q-${Date.now()}-${Math.floor(Math.random() * 9999)}`;
      const defaultPriority = this.config?.engine?.default_priority;
      const priority = opts?.priority
        ?? (["high", "normal", "low"].includes(defaultPriority) ? defaultPriority : "normal");
      const item: QueueItem = {
        id,
        url,
        route,
        title: url,
        state: "queued",
        progress: 0,
        downloadedBytes: 0,
        totalBytes: 0,
        bytesPerSec: 0,
        message: null,
        mode: this.defaultMode,
        priority,
        speedLimitKbps: opts?.speedLimitKbps ?? null,
        expectedSha256: opts?.expectedSha256,
        attempt: 0,
        retryAt: null,
        createdAt: Date.now(),
      };
      this.items.unshift(item);
      if (route === "torrent_or_magnet") {
        await this.startTorrent(id, url);
      } else {
        await this.startHttp(id, url, opts);
      }
    },

    // ----- HTTP -----------------------------------------------------------

    async startHttp(id: string, url: string, opts?: any) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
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
            expected_sha256: opts?.expectedSha256 || item.expectedSha256 || null,
            chunks: opts?.chunks || null,
            speed_limit_kbps: opts?.speedLimitKbps ?? item.speedLimitKbps ?? null,
            priority: opts?.priority || item.priority || "normal",
          },
        });
        item.outPath = result.path;
        item.sha256 = result.sha256;
        item.verified = result.verified;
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
          this.noteTerminal("completed");
        } else {
          item.state = "error";
          item.message = "SHA-256 mismatch - the downloaded file does not match the expected checksum.";
          item.errorCode = "CHECKSUM_MISMATCH";
          this.noteTerminal("error");
        }
      } catch (e: any) {
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
        this.noteTerminal(item.state);
      }
    },

    async pauseHttp(id: string) {
      try { await invoke("ipc_http_pause", { jobId: id }); } catch { /* job already finished */ }
    },
    async resumeHttp(id: string) {
      try {
        const ok = await invoke<boolean>("ipc_http_resume", { jobId: id });
        if (!ok) {
          const item = this.items.find((i) => i.id === id);
          if (item) await this.startHttp(id, item.url);
        }
      } catch { /* job already finished */ }
    },
    async cancelHttp(id: string) {
      try { await invoke("ipc_http_cancel", { jobId: id }); } catch { /* job already finished */ }
    },

    async setItemOptions(id: string, opts: { priority?: "high" | "normal" | "low"; speedLimitKbps?: number | null }) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      if (opts.priority) item.priority = opts.priority;
      if (opts.speedLimitKbps !== undefined) {
        item.speedLimitKbps = opts.speedLimitKbps && opts.speedLimitKbps > 0 ? opts.speedLimitKbps : null;
      }
      if (item.route === "direct_chunked_http") {
        try {
          await invoke("ipc_http_set_options", {
            jobId: id,
            speedLimitKbps: item.speedLimitKbps ?? null,
            priority: item.priority ?? "normal",
          });
        } catch {
          // Snapshot still carries the new values for the next retry/resume.
        }
      }
    },

    // ----- Update Download Link -------------------------------------------

    openUpdateLink(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      this.updateLinkModal = {
        open: true,
        jobId: id,
        route: item.route,
        url: item.url,
        newUrl: "",
        probe: null,
        busy: false,
        error: null,
      };
    },

    closeUpdateLink() {
      this.updateLinkModal.open = false;
      this.updateLinkModal.busy = false;
    },

    async probeUpdateLink(newUrl: string) {
      const m = this.updateLinkModal;
      const clean = normalizeUrl(newUrl);
      if (!clean) {
        m.error = "Enter a valid replacement URL.";
        return null;
      }
      m.newUrl = clean;
      m.busy = true;
      m.error = null;
      m.probe = null;
      try {
        let probe: any;
        if (m.route === "direct_chunked_http") {
          probe = await invoke<any>("ipc_http_probe_link", { jobId: m.jobId, newUrl: clean });
        } else if (m.route === "torrent_or_magnet") {
          probe = await invoke<any>("ipc_verify_magnet", { uri: clean });
          probe = {
            ...probe,
            compatible: !!probe.valid,
            can_resume: false,
            reason: probe.valid ? "magnet verified" : (probe.problem || "invalid magnet"),
          };
        } else {
          probe = { compatible: true, can_resume: false, reason: "media links are re-probed by the extractor" };
        }
        m.probe = probe;
        return probe;
      } catch (e: any) {
        const info = errorInfo(e);
        m.error = info.message;
        return null;
      } finally {
        m.busy = false;
      }
    },

    async applyUpdateLink(mode?: "resume" | "fresh" | "overwrite") {
      const m = this.updateLinkModal;
      if (!m.open || !m.jobId) return;
      const item = this.items.find((i) => i.id === m.jobId);
      if (!item) return;
      const newUrl = normalizeUrl(m.newUrl);
      if (!newUrl) {
        m.error = "Enter a valid replacement URL.";
        return;
      }
      m.busy = true;
      m.error = null;
      try {
        if (m.route === "direct_chunked_http") {
          const res = await invoke<any>("ipc_http_update_link", {
            jobId: m.jobId,
            newUrl,
            mode: mode ?? null,
            overwrite: mode === "overwrite" ? true : null,
          });
          item.url = newUrl;
          item.state = "completed";
          item.progress = 1;
          item.message = null;
          item.errorCode = undefined;
          item.verified = res?.verified;
          item.sha256 = res?.sha256 ?? item.sha256;
          item.outPath = res?.path ?? item.outPath;
          if (res?.bytes) {
            item.totalBytes = nonNegative(res.bytes);
            item.downloadedBytes = item.totalBytes;
          }
        } else if (m.route === "media_platform_extractor") {
          item.url = newUrl;
          item.state = "running";
          item.message = "link updated; re-running with the same options";
          item.errorCode = undefined;
          m.open = false;
          void this.reinvokeMedia(item);
          return;
        } else {
          item.url = newUrl;
          item.state = "queued";
          item.message = null;
          item.errorCode = undefined;
          m.open = false;
          await this.startTorrent(item.id, newUrl);
          return;
        }
        m.open = false;
        this.noteTerminal("completed");
      } catch (e: any) {
        const info = errorInfo(e);
        m.error = info.message;
        if (info.code === "LINK_MISMATCH" || info.code === "RANGE_MISMATCH") {
          m.probe = { ...(m.probe ?? {}), compatible: false, can_resume: false, reason: info.message };
        }
      } finally {
        m.busy = false;
      }
    },

    async reinvokeMedia(item: QueueItem) {
      try {
        const res = await invoke<any>("ipc_media_update_link", {
          jobId: item.id,
          newUrl: item.url,
        });
        if (res?.path) item.outPath = res.path;
        if (res?.sha256) item.sha256 = res.sha256;
        if (typeof res?.verified === "boolean") item.verified = res.verified;
        if (res?.title) item.title = res.title;
        if (res?.status === "completed" && res?.path) {
          item.state = "completed";
          item.progress = 1;
          item.message = null;
          item.errorCode = undefined;
          this.noteTerminal("completed");
        } else if (res?.status === "cancelled") {
          item.state = "cancelled";
          item.message = res.message || "cancelled by user";
        } else {
          const info = errorInfo(res?.error_code ? `${res.error_code}: ${res.message || "media download failed"}` : (res?.message || "media download failed"));
          item.state = "error";
          item.message = info.message;
          item.errorCode = res?.error_code || info.code;
          if (res?.quarantined_path) item.quarantinedPath = res.quarantined_path;
          this.noteTerminal("error");
        }
      } catch (e: any) {
        const info = errorInfo(e);
        item.state = "error";
        item.message = info.message;
        item.errorCode = info.code;
        this.noteTerminal("error");
      }
    },

    // ----- Torrent --------------------------------------------------------

    async startTorrent(id: string, source: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
      item.bytesPerSec = 0;
      try {
        // Pass our queue id so torrent://progress events match this card.
        const job = await invoke<any>("ipc_torrent_add", { source, jobId: id });
        if (job && job.state === "error") {
          item.state = "error";
          const info = errorInfo(job.message || "torrent backend failed to start");
          item.message = info.message;
          item.errorCode = info.code;
          this.noteTerminal("error");
        }
      } catch (e: any) {
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
        this.noteTerminal(item.state);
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
      priority?: "high" | "normal" | "low";
      speedLimitKbps?: number | null;
      expectedSha256?: string;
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
        priority: params.priority ?? "normal",
        speedLimitKbps: params.speedLimitKbps ?? null,
        expectedSha256: params.expectedSha256,
        attempt: 0,
        retryAt: null,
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
          error_code?: string | null;
          sha256?: string | null;
          verified?: boolean | null;
          quarantined_path?: string | null;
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
            priority: item.priority ?? "normal",
            speed_limit_kbps: item.speedLimitKbps ?? null,
            expected_sha256: item.expectedSha256 ?? null,
          },
        });
        const ok = res.status === "completed" && typeof res.path === "string" && res.path.length > 0;
        if (res.title) item.title = res.title;
        if (res.path) item.outPath = res.path;
        if (res.sha256) item.sha256 = res.sha256;
        if (typeof res.verified === "boolean") item.verified = res.verified;
        if (res.error_code) item.errorCode = res.error_code;
        if (res.quarantined_path) item.quarantinedPath = res.quarantined_path;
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
          this.noteTerminal("completed");
          return;
        }
        if (res.status === "cancelled") {
          item.state = "cancelled";
          item.message = res.message || "cancelled by user";
          item.bytesPerSec = 0;
          this.noteTerminal("cancelled");
          return;
        }
        if (res.status === "paused") {
          item.state = "paused";
          item.message = res.message || "paused by user";
          item.bytesPerSec = 0;
          return;
        }
        const rawMsg =
          res.error_code
            ? `${res.error_code}: ${res.message || "media download failed"}`
            : (res.message ||
              (res.status === "completed"
                ? "completed without an output file path"
                : "media download failed"));
        const info = errorInfo(rawMsg);
        item.state = "error";
        item.message = info.message;
        item.errorCode = res.error_code || info.code;
        item.bytesPerSec = 0;
        this.noteTerminal("error");
      } catch (e: any) {
        // A media://progress event can complete the item while the invoke is
        // still unwinding; re-read through the widened state type.
        if ((item.state as string) === "completed") return;
        const info = errorInfo(e);
        item.state = info.code === "CANCELLED" || info.code === "SHUTDOWN" ? "cancelled" : "error";
        item.message = info.message;
        item.errorCode = info.code;
        item.bytesPerSec = 0;
        this.noteTerminal(item.state);
      }
    },
    async pauseMedia(id: string) {
      try { await invoke("ipc_media_pause", { jobId: id }); } catch { /* job already finished */ }
    },
    async resumeMedia(id: string) {
      try {
        const ok = await invoke<boolean>("ipc_media_resume", { jobId: id });
        if (!ok) {
          const item = this.items.find((i) => i.id === id);
          if (item) await this.runMediaDownload(item);
        }
      } catch { /* job already finished */ }
    },
    async cancelMedia(id: string) {
      try { await invoke("ipc_media_cancel", { jobId: id }); } catch { /* job already finished */ }
    },

    // ----- progress application ------------------------------------------

    applyProgress(p: any) {
      const item = this.items.find((i) => i.id === p?.job_id);
      if (!item) return;
      const state = String(p.state || "");
      // Completed is terminal except for an authoritative post-verify error
      // (e.g. checksum mismatch -> quarantined) overriding it.
      if (item.state === "completed" && state !== "error") return;
      item.downloadedBytes = nonNegative(p.downloaded_bytes);
      item.totalBytes = nonNegative(p.total_bytes);
      item.bytesPerSec = nonNegative(p.bytes_per_sec);
      item.progress = toPercentFraction(p.percent);
      if (JOB_STATES.includes(state as JobState)) item.state = state as JobState;
      if (p.attempt != null) item.attempt = nonNegative(p.attempt);
      if (state === "completed") {
        item.progress = 1;
        item.bytesPerSec = 0;
        item.message = null;
        item.errorCode = undefined;
        if (typeof p.path === "string" && p.path) item.outPath = p.path;
        if (typeof p.sha256 === "string" && p.sha256) item.sha256 = p.sha256;
        if (typeof p.verified === "boolean") item.verified = p.verified;
        this.noteTerminal("completed");
        return;
      }
      if (state === "retrying") {
        item.bytesPerSec = 0;
        item.retryAt = Date.now() + nonNegative(p.retry_in_ms);
        if (p.message) item.message = String(p.message);
        item.errorCode = p.error_code ? String(p.error_code) : "RETRY_BACKOFF";
        return;
      }
      if (state === "paused") {
        item.bytesPerSec = 0;
        item.retryAt = null;
        item.message = p.message ? String(p.message) : "paused by user";
        return;
      }
      if (state === "error") {
        const raw = p.message ? String(p.message) : (p.error_code ? String(p.error_code) : "download failed");
        const info = errorInfo(p.error_code && !String(raw).includes(String(p.error_code)) ? `${p.error_code}: ${raw}` : raw);
        item.state = "error";
        item.message = info.message;
        item.errorCode = p.error_code ? String(p.error_code) : info.code;
        item.bytesPerSec = 0;
        item.retryAt = null;
        if (p.quarantined_path) item.quarantinedPath = String(p.quarantined_path);
        if (typeof p.verified === "boolean") item.verified = p.verified;
        if (typeof p.sha256 === "string" && p.sha256) item.sha256 = p.sha256;
        if (p.quarantined_path) item.outPath = undefined;
        this.noteTerminal("error");
        return;
      }
      if (state === "cancelled") {
        item.bytesPerSec = 0;
        item.retryAt = null;
        item.message = p.message ? String(p.message) : "cancelled by user";
        this.noteTerminal("cancelled");
        return;
      }
      if (p.path) item.outPath = String(p.path);
      if (p.message) {
        if (state === "error") {
          const info = errorInfo(p.message);
          item.message = info.message;
          item.errorCode = info.code;
        } else {
          item.message = String(p.message);
        }
      }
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
      const pstate = String(p.state || "");
      // A post-verify error (checksum mismatch -> quarantined) is allowed to
      // override the worker's earlier completed event; every other late event
      // after completed is ignored.
      if (item.state === "completed" && pstate !== "error") return;
      item.downloadedBytes = nonNegative(p.downloaded_bytes ?? 0);
      item.totalBytes = nonNegative(p.total_bytes ?? 0);
      item.bytesPerSec = nonNegative(p.bytes_per_sec ?? 0);
      item.progress = toPercentFraction(p.percent ?? 0);
      if (p.title) item.title = p.title;
      if (pstate === "cancelled") {
        item.state = "cancelled";
        item.message = p.message || "cancelled by user";
        item.bytesPerSec = 0;
        this.noteTerminal("cancelled");
        return;
      }
      if (pstate === "error") {
        const raw = p.error_code && p.message ? `${p.error_code}: ${p.message}` : (p.message || "media download failed");
        const info = errorInfo(raw);
        item.state = "error";
        item.message = info.message;
        item.errorCode = p.error_code || info.code;
        item.bytesPerSec = 0;
        if (p.quarantined_path) item.quarantinedPath = String(p.quarantined_path);
        if (typeof p.verified === "boolean") item.verified = p.verified;
        if (typeof p.sha256 === "string" && p.sha256) item.sha256 = p.sha256;
        if (p.quarantined_path) {
          item.outPath = undefined;
          item.progress = 0;
        }
        this.noteTerminal("error");
        return;
      }
      if (pstate === "paused") {
        item.state = "paused";
        item.bytesPerSec = 0;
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
        if (typeof p.sha256 === "string" && p.sha256) item.sha256 = p.sha256;
        if (typeof p.verified === "boolean") item.verified = p.verified;
        if (item.totalBytes <= 0) item.totalBytes = item.downloadedBytes;
        if (item.downloadedBytes <= 0) item.downloadedBytes = item.totalBytes;
        this.noteTerminal("completed");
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
      const path = typeof p?.path === "string" && p.path ? p.path : null;

      const applyTo = (item: QueueItem) => {
        if (item.state === "completed" && state !== "completed" && state !== "error") return;
        if (path) item.outPath = path;
        if (total > 0) item.totalBytes = total;
        if (downloaded > 0 || state === "completed") item.downloadedBytes = downloaded;
        else if (item.totalBytes > 0) item.downloadedBytes = Math.floor(item.totalBytes * progress);
        item.bytesPerSec = state === "completed" || state === "error" || state === "cancelled" ? 0 : speed;
        item.progress = state === "completed" ? 1 : progress;
        if (state === "completed") {
          const was = item.state;
          item.state = "completed";
          item.message = null;
          item.errorCode = undefined;
          item.bytesPerSec = 0;
          if (item.totalBytes > 0) item.downloadedBytes = item.totalBytes;
          if (was !== "completed") this.noteTerminal("completed");
          return;
        }
        if (state === "error") {
          const info = errorInfo(msg || "torrent backend failed");
          item.state = "error";
          item.message = info.message;
          item.errorCode = info.code;
          item.bytesPerSec = 0;
          this.noteTerminal("error");
          return;
        }
        if (state === "cancelled") {
          item.state = "cancelled";
          item.message = msg || "cancelled by user";
          item.bytesPerSec = 0;
          this.noteTerminal("cancelled");
          return;
        }
        if (state === "paused") {
          if (item.state !== "cancelled") item.state = "paused";
          if (msg) item.message = msg;
          return;
        }
        if (state === "running") {
          if (item.state === "running" || item.state === "paused" || item.state === "queued" || item.state === "retrying") {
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
      if (!item || !["running", "retrying", "queued"].includes(item.state)) return;
      item.state = "paused";
      item.retryAt = null;
      if (item.route === "direct_chunked_http") this.pauseHttp(id);
      else if (item.route === "media_platform_extractor") this.pauseMedia(id);
      else if (item.route === "torrent_or_magnet") this.pauseTorrent(id);
    },

    resume(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item || item.state !== "paused") return;
      item.state = "running";
      item.message = null;
      item.errorCode = undefined;
      if (item.route === "direct_chunked_http") void this.resumeHttp(id);
      else if (item.route === "media_platform_extractor") void this.resumeMedia(id);
      else if (item.route === "torrent_or_magnet") void this.resumeTorrent(id);
    },

    cancel(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (!item) return;
      const active = ACTIVE_STATES.includes(item.state);
      item.state = "cancelled";
      item.bytesPerSec = 0;
      item.retryAt = null;
      if (!active) return;
      if (item.route === "direct_chunked_http") void this.cancelHttp(id);
      else if (item.route === "media_platform_extractor") void this.cancelMedia(id);
      else if (item.route === "torrent_or_magnet") void this.cancelTorrent(id);
      this.noteTerminal("cancelled");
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
      // Retry keeps recorded progress/outPath so journal-backed resume can
      // continue partial chunks instead of wiping the card.
      item.state = "queued";
      item.message = null;
      item.errorCode = undefined;
      item.bytesPerSec = 0;
      item.retryAt = null;
      if (item.quarantinedPath) {
        // The previous artifact was quarantined as corrupt: a retry is a
        // fresh download, not a resume.
        item.quarantinedPath = undefined;
        item.verified = undefined;
        item.progress = 0;
        item.downloadedBytes = 0;
        item.outPath = undefined;
      }
      if (item.route === "torrent_or_magnet") {
        await this.startTorrent(id, item.url);
      } else if (item.route === "media_platform_extractor") {
        let resumed = false;
        try {
          resumed = await invoke<boolean>("ipc_media_resume", { jobId: id });
        } catch {
          resumed = false;
        }
        if (!resumed) {
          // Re-run in place with the stored format options - no duplicate card
          // and no FormatModal round-trip.
          await this.runMediaDownload(item);
        } else {
          item.state = "running";
        }
      } else {
        let resumed = false;
        try {
          resumed = await invoke<boolean>("ipc_http_resume", { jobId: id });
        } catch {
          resumed = false;
        }
        if (resumed) {
          item.state = "running";
        } else {
          await this.startHttp(id, item.url);
        }
      }
    },

    remove(id: string) {
      const item = this.items.find((i) => i.id === id);
      if (item && ACTIVE_STATES.includes(item.state)) {
        // Stop backend work before dropping the card so the child process,
        // partial chunks and torrent peers don't continue invisibly.
        if (item.route === "direct_chunked_http") void this.cancelHttp(id);
        else if (item.route === "media_platform_extractor") void this.cancelMedia(id);
        else if (item.route === "torrent_or_magnet") void this.cancelTorrent(id);
        this.noteTerminal("cancelled");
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
