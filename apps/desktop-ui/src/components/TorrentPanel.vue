<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { friendlyError } from "../utils/errors";
import { useQueueStore } from "../stores/queue";

interface TorrentJob {
  id: string;
  source: string;
  output_dir: string;
  state: string;
  progress: number;
  down_speed: number;
  up_speed: number;
  total_bytes: number;
  downloaded_bytes: number;
  message: string | null;
  output_path?: string | null;
}

interface TorrentBackendStatus {
  backend: string | null;
  backend_path: string | null;
  rqbit_available: boolean;
  aria2c_available: boolean;
  bundled_dir: string;
  active_count: number;
  paused_count: number;
  dht_enabled: boolean;
}

const store = useQueueStore();
const jobs = ref<TorrentJob[]>([]);
const status = ref<TorrentBackendStatus | null>(null);
const loadError = ref<string | null>(null);
const actionError = ref<string | null>(null);
let timer: number | null = null;

async function refresh() {
  try {
    jobs.value = await invoke<TorrentJob[]>("ipc_torrent_list");
    loadError.value = null;
  } catch (e) {
    jobs.value = [];
    loadError.value = friendlyError(e);
  }
  try {
    status.value = await invoke<TorrentBackendStatus>("ipc_torrent_status");
  } catch {
    status.value = null;
  }
}

async function act(kind: "pause" | "resume" | "cancel", id: string) {
  actionError.value = null;
  try {
    await invoke(`ipc_torrent_${kind}`, { id });
    await refresh();
  } catch (e) {
    actionError.value = friendlyError(e);
  }
}

function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  return `${(n / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

function pct(j: TorrentJob): number {
  const p = Number(j.progress);
  if (!Number.isFinite(p)) return 0;
  return Math.min(100, Math.max(0, p * 100));
}

// Idle sidebar stays clean: backend readiness / bin paths live in Diagnostics.
// The inline NO_TORRENT_BACKEND card only appears after the operator actually
// queued a torrent or magnet (store item on the torrent route).
const torrentAttempted = computed(() =>
  store.items.some((i) => i.route === "torrent_or_magnet"),
);
const torrentCount = computed(() => {
  if (status.value) return (status.value.active_count || 0) + (status.value.paused_count || 0);
  return jobs.value.length;
});
const showBackendDiagnostic = computed(
  () => torrentAttempted.value && !!status.value && !status.value.backend,
);

onMounted(() => {
  void refresh();
  timer = window.setInterval(() => void refresh(), 2000);
});

onUnmounted(() => {
  if (timer !== null) {
    window.clearInterval(timer);
    timer = null;
  }
});
</script>

<template>
  <div class="panel torrent-panel">
    <div class="panel-head">
      <h3>Torrents</h3>
      <span v-if="torrentCount > 0" class="count-chip">{{ torrentCount }}</span>
    </div>

    <div v-if="showBackendDiagnostic && status" class="torrent-hint dim">
      Torrent backend unavailable &mdash; search path and binaries are listed in Diagnostics
      &rarr; Torrent backend.
    </div>

    <div v-if="loadError" class="inline-error">{{ loadError }}</div>
    <div v-if="actionError" class="inline-error">{{ actionError }}</div>

    <div v-if="jobs.length === 0 && !showBackendDiagnostic" class="empty-inline">
      No active torrents. Paste a magnet or .torrent link above.
    </div>

    <div v-for="j in jobs" :key="j.id" class="torrent-item">
      <div class="torrent-row">
        <div class="torrent-source" :title="j.source">{{ j.source }}</div>
        <span class="badge" :class="j.state">{{ j.state }}</span>
      </div>
      <div class="bar">
        <div :style="{ width: pct(j).toFixed(1) + '%' }"></div>
      </div>
      <div class="torrent-meta">
        <span>{{ fmtBytes(j.downloaded_bytes) }} / {{ fmtBytes(j.total_bytes) }}</span>
        <span>&darr; {{ fmtBytes(j.down_speed) }}/s</span>
        <span>&uarr; {{ fmtBytes(j.up_speed) }}/s</span>
      </div>
      <div v-if="j.message" class="torrent-msg">{{ j.message }}</div>
      <div v-if="j.output_path" class="out-path" :title="j.output_path">
        <span class="mono">{{ j.output_path }}</span>
      </div>
      <div class="row-actions">
        <button v-if="j.state === 'running'" @click="act('pause', j.id)">Pause</button>
        <button v-else-if="j.state === 'paused'" @click="act('resume', j.id)">Resume</button>
        <button
          v-if="['running', 'paused', 'queued'].includes(j.state)"
          class="danger-ghost"
          @click="act('cancel', j.id)"
        >
          Cancel
        </button>
        <button
          v-if="j.state === 'completed' && j.output_path"
          class="small"
          @click="store.openFolder(j.output_path)"
        >
          Open Folder
        </button>
        <button
          v-if="j.state === 'completed' && j.output_path"
          class="small"
          @click="store.copyPath(j.output_path)"
        >
          Copy Path
        </button>
      </div>
    </div>
  </div>
</template>
