<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { friendlyError } from "../utils/errors";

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
}

const jobs = ref<TorrentJob[]>([]);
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
      <span class="count-chip">{{ jobs.length }}</span>
    </div>

    <div v-if="loadError" class="inline-error">{{ loadError }}</div>
    <div v-if="actionError" class="inline-error">{{ actionError }}</div>

    <div v-if="jobs.length === 0" class="empty-inline">
      No active torrents yet. Paste a magnet or .torrent link above.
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
      </div>
    </div>
  </div>
</template>
