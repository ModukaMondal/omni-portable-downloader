<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore } from "../stores/queue";
import { friendlyError } from "../utils/errors";

const emit = defineEmits<{ (e: "close"): void }>();
const store = useQueueStore();

const engine = ref<any>(null);
const snapshot = ref<any>(null);
const torrentStatus = ref<any>(null);
const supportLog = ref<any>(null);
const cleanup = ref<any>(null);
const error = ref<string | null>(null);
const busy = ref(false);
const localeList = ref<string[]>([]);
const localePick = ref(store.locale || "en");
const localeJson = ref("");
const localeMsg = ref<string | null>(null);
let timer: number | null = null;

function fmtTime(sec: number): string {
  const n = Number(sec);
  if (!Number.isFinite(n) || n <= 0) return "";
  try { return new Date(n * 1000).toLocaleString(); } catch { return ""; }
}
function fmtBytes(n: number): string {
  const v = Number(n);
  if (!Number.isFinite(v) || v <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(v) / Math.log(1024)));
  return `${(v / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

async function refresh() {
  error.value = null;
  try {
    const [eng, snap, tstatus] = await Promise.all([
      invoke<any>("ipc_engine_status").catch(() => null),
      invoke<any>("ipc_diagnostics_snapshot"),
      invoke<any>("ipc_torrent_status").catch(() => null),
    ]);
    engine.value = eng;
    snapshot.value = snap;
    torrentStatus.value = tstatus;
  } catch (e) {
    error.value = friendlyError(e);
  }
}

async function exportLog() {
  busy.value = true;
  error.value = null;
  try {
    supportLog.value = await invoke<any>("ipc_export_support_log");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    busy.value = false;
  }
}

async function cleanupTemp() {
  busy.value = true;
  error.value = null;
  try {
    cleanup.value = await invoke<any>("ipc_cleanup_temp");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    busy.value = false;
  }
}

async function loadLocales() {
  try {
    const list = await invoke<string[]>("ipc_locale_list");
    localeList.value = Array.isArray(list) ? list : [];
    if (!localeList.value.includes(localePick.value)) localeList.value.push(localePick.value);
    await loadLocaleMessages(localePick.value);
  } catch (e) {
    localeMsg.value = friendlyError(e);
  }
}

async function loadLocaleMessages(loc: string) {
  localeMsg.value = null;
  try {
    const res = await invoke<any>("ipc_locale_get", { locale: loc });
    localeJson.value = JSON.stringify(res?.messages || {}, null, 2);
  } catch (e) {
    localeMsg.value = friendlyError(e);
  }
}

async function saveLocale() {
  localeMsg.value = null;
  let parsed: any;
  try {
    parsed = JSON.parse(localeJson.value || "{}");
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      throw new Error("locale messages must be a JSON object");
    }
  } catch (e: any) {
    localeMsg.value = `Invalid JSON: ${e?.message || e}`;
    return;
  }
  try {
    await invoke("ipc_locale_set", { locale: localePick.value, messages: parsed });
    await store.loadLocale(localePick.value);
    localeMsg.value = `Saved locale ${localePick.value} into data/locales/.`;
  } catch (e) {
    localeMsg.value = friendlyError(e);
  }
}

onMounted(() => {
  void refresh();
  void loadLocales();
  timer = window.setInterval(() => void refresh(), 3000);
});
onUnmounted(() => {
  if (timer !== null) {
    window.clearInterval(timer);
    timer = null;
  }
});
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('close')">
    <div class="modal diagnostics-modal">
      <h2>Diagnostics &amp; Engine</h2>
      <div v-if="error" class="inline-error">{{ error }}</div>

      <div v-if="torrentStatus" class="inspector-result">
        <div class="section-title">Torrent backend</div>
        <div class="row">
          <label>Backend</label>
          <span class="val" :class="torrentStatus.backend ? 'ok-text' : 'warn-text'">{{ torrentStatus.backend || "none detected" }}</span>
        </div>
        <div class="row"><label>Backend path</label><span class="val break mono">{{ torrentStatus.backend_path || "not found" }}</span></div>
        <div class="row">
          <label>rqbit / aria2c</label>
          <span class="val">{{ torrentStatus.rqbit_available ? "ready" : "missing" }} / {{ torrentStatus.aria2c_available ? "ready" : "missing" }}</span>
        </div>
        <div class="row"><label>Search path</label><span class="val break mono">{{ torrentStatus.bundled_dir }}</span></div>
        <div class="row"><label>Active / paused</label><span class="val">{{ torrentStatus.active_count }} / {{ torrentStatus.paused_count }}</span></div>
        <div class="row"><label>DHT</label><span class="val">{{ torrentStatus.dht_enabled ? "on" : "off" }}</span></div>
        <div class="row-actions">
          <button class="small" type="button" @click="store.openFolder(torrentStatus.bundled_dir)">Open bin folder</button>
        </div>
        <div v-if="!torrentStatus.backend" class="disclaimer">
          No torrent backend found. Place rqbit or aria2c in the portable bin folder above
          (or on PATH), then retry the magnet or .torrent download.
        </div>
      </div>

      <div v-if="engine" class="inspector-result">
        <div class="row"><label>Running</label><span class="val">{{ engine.running?.length ?? 0 }} / {{ engine.max_concurrent_jobs }}</span></div>
        <div class="row"><label>Pending queue</label><span class="val">{{ engine.pending?.length ?? 0 }}</span></div>
        <div class="row"><label>Global speed cap</label><span class="val">{{ engine.global_speed_limit_kbps || "unlimited" }} KB/s</span></div>
        <div class="row"><label>HTTP chunks</label><span class="val">{{ engine.http_chunks_per_file }}</span></div>
        <div class="row"><label>Torrent DHT</label><span class="val">{{ engine.torrent_enable_dht ? "enabled" : "disabled" }}</span></div>
      </div>

      <div v-if="snapshot" class="inspector-result">
        <div class="row"><label>Portable root</label><span class="val break">{{ snapshot.portable_root }}</span></div>
        <div class="row"><label>Platform</label><span class="val">{{ snapshot.platform }} &middot; {{ snapshot.version }}</span></div>
        <div class="row"><label>App PID</label><span class="val">{{ snapshot.app_pid }}</span></div>
        <div class="row"><label>Worker PID</label><span class="val">{{ snapshot.worker_pid ?? "not running" }}</span></div>
        <div class="row"><label>Torrent PIDs</label><span class="val">{{ (snapshot.torrent_children || []).join(", ") || "none" }}</span></div>
        <div class="row"><label>Active HTTP</label><span class="val">{{ (snapshot.active_http_jobs || []).join(", ") || "none" }}</span></div>
        <div class="row"><label>Snapshot at</label><span class="val">{{ fmtTime(snapshot.generated_at) }}</span></div>
        <div class="section-title">Process tree</div>
        <ul class="issue-list mono">
          <li v-for="p in snapshot.process_tree || []" :key="p.pid">
            {{ "  ".repeat(p.depth || 0) }}{{ p.pid }} &larr; {{ p.ppid }} &middot; {{ p.name }} [{{ p.role }}]
          </li>
          <li v-if="!(snapshot.process_tree || []).length">no child processes</li>
        </ul>
        <div class="section-title">Active journals</div>
        <ul class="issue-list">
          <li v-for="j in snapshot.active_journals || []" :key="j.job_id">
            {{ j.job_id }} &middot; {{ j.kind }} &middot; {{ j.state }} &middot; {{ fmtBytes(j.downloaded_bytes) }}/{{ fmtBytes(j.total_bytes) }}
          </li>
          <li v-if="!(snapshot.active_journals || []).length">none</li>
        </ul>
        <div class="section-title">Logs</div>
        <ul class="issue-list mono">
          <li v-for="l in snapshot.logs || []" :key="l">{{ l }}</li>
        </ul>
      </div>

      <div class="row-actions">
        <button :disabled="busy" @click="refresh">Refresh</button>
        <button :disabled="busy" @click="exportLog">{{ busy ? "Working..." : "Export redacted support log" }}</button>
        <button :disabled="busy" @click="cleanupTemp">Cleanup temp / staging</button>
      </div>

      <div v-if="supportLog" class="inspector-result">
        <div class="row"><label>Support log</label><span class="val break mono">{{ supportLog.path }}</span></div>
        <div class="row"><label>SHA-256</label><span class="val break mono">{{ supportLog.sha256 }}</span></div>
        <div class="row"><label>Redactions</label><span class="val">{{ supportLog.redactions }}</span></div>
        <div class="row-actions">
          <button class="small" @click="store.openFolder(supportLog.path)">Open Folder</button>
          <button class="small" @click="store.copyPath(supportLog.path)">Copy Path</button>
        </div>
      </div>

      <div v-if="cleanup" class="inspector-result">
        <div class="row"><label>Freed</label><span class="val">{{ fmtBytes(cleanup.freed_bytes) }}</span></div>
        <div class="row"><label>Removed</label><span class="val">{{ (cleanup.removed_paths || []).length }} paths</span></div>
        <div class="row"><label>Kept</label><span class="val">{{ (cleanup.kept_paths || []).join("; ") || "none" }}</span></div>
      </div>

      <h3>Localization cache</h3>
      <div class="about-grid">
        <div class="field">
          <label>Locale</label>
          <select v-model="localePick" @change="loadLocaleMessages(localePick)">
            <option v-for="l in localeList" :key="l" :value="l">{{ l }}</option>
          </select>
        </div>
      </div>
      <div class="field">
        <label>Messages JSON (stored under data/locales/)</label>
        <textarea v-model="localeJson" rows="6" class="mono" spellcheck="false"></textarea>
      </div>
      <div class="row-actions">
        <button class="small" @click="saveLocale">Save locale</button>
        <span v-if="localeMsg" class="save-notice">{{ localeMsg }}</span>
      </div>

      <div class="actions">
        <button @click="emit('close')">Close</button>
      </div>
    </div>
  </div>
</template>
