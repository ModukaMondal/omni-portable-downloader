<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { useQueueStore, type QueueItem } from "../stores/queue";

const store = useQueueStore();
const now = ref(Date.now());
let tick: number | null = null;
const revealMsg = ref<Record<string, string>>({});
const copied = ref<Record<string, boolean>>({});

onMounted(() => {
  tick = window.setInterval(() => {
    now.value = Date.now();
  }, 500);
});
onUnmounted(() => {
  if (tick !== null) {
    window.clearInterval(tick);
    tick = null;
  }
});

function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  return `${(n / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}
function fmtSpeed(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "0 B/s";
  return fmtBytes(bps) + "/s";
}
function pct(p: number): number {
  const n = Number(p);
  if (!Number.isFinite(n)) return 0;
  return Math.min(100, Math.max(0, n * 100));
}
function stateLabel(s: string): string {
  return s.replace(/_/g, " ");
}
function retrySeconds(item: QueueItem): number {
  if (item.state !== "retrying" || !item.retryAt) return 0;
  return Math.max(0, Math.ceil((item.retryAt - now.value) / 1000));
}
function canUpdateLink(item: QueueItem): boolean {
  const code = item.errorCode || "";
  return ["EXPIRED_LINK", "LINK_MISMATCH", "RANGE_MISMATCH"].includes(code);
}
function onPriority(item: QueueItem, e: Event) {
  const value = (e.target as HTMLSelectElement).value as "high" | "normal" | "low";
  void store.setItemOptions(item.id, { priority: value });
}
function onSpeed(item: QueueItem, e: Event) {
  const raw = Number((e.target as HTMLInputElement).value);
  const value = Number.isFinite(raw) && raw > 0 ? Math.floor(raw) : null;
  void store.setItemOptions(item.id, { speedLimitKbps: value });
}
async function openFolder(item: QueueItem) {
  const res: any = await store.openFolder(item.outPath ?? "");
  revealMsg.value = {
    ...revealMsg.value,
    [item.id]: res?.ok ? "" : (res?.message || "Could not open the output folder."),
  };
}
async function copyPath(item: QueueItem) {
  const ok = await store.copyPath(item.outPath ?? "");
  copied.value = { ...copied.value, [item.id]: ok };
  if (ok) {
    window.setTimeout(() => {
      copied.value = { ...copied.value, [item.id]: false };
    }, 1600);
  }
}
</script>

<template>
  <div class="queue">
    <div v-if="store.items.length === 0" class="empty-state">
      <div class="empty-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" width="34" height="34" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">
          <path d="M12 4v10" />
          <path d="m8 10 4 4 4-4" />
          <path d="M5 19h14" />
        </svg>
      </div>
      <div class="empty-title">Queue is empty</div>
      <div class="empty-sub">
        Paste a URL above to start. Video, audio, direct HTTP, torrents and magnets all work.
      </div>
    </div>

    <div
      v-for="item in store.items"
      :key="item.id"
      class="queue-item"
      :class="'state-' + item.state"
    >
      <div class="row1">
        <div class="title" :title="item.title || item.url">{{ item.title || item.url }}</div>
        <span class="badge" :class="item.state">{{ stateLabel(item.state) }}</span>
      </div>
      <div class="meta">
        <span v-if="item.route === 'torrent_or_magnet'">Torrent / Magnet</span>
        <span v-else-if="item.route === 'direct_chunked_http'">Direct HTTP</span>
        <span v-else>Media ({{ item.mode }}<span v-if="item.container"> &middot; {{ item.container.toUpperCase() }}</span><span v-if="item.resolution"> &middot; {{ item.resolution }}p</span><span v-if="item.audioFormat"> &middot; {{ item.audioFormat.toUpperCase() }}@{{ item.audioBitrate }}k</span>)</span>
        &middot; {{ fmtBytes(item.downloadedBytes) }}<span v-if="item.totalBytes"> / {{ fmtBytes(item.totalBytes) }}</span>
        <span v-if="item.bytesPerSec"> &middot; {{ fmtSpeed(item.bytesPerSec) }}</span>
        <span class="progress-pct">{{ pct(item.progress).toFixed(0) }}%</span>
      </div>
      <div class="bar">
        <div :style="{ width: pct(item.progress).toFixed(1) + '%' }"></div>
      </div>

      <div class="item-controls">
        <label class="mini-label">Priority</label>
        <select
          class="mini-select"
          :value="item.priority ?? 'normal'"
          title="Scheduler priority lane"
          @change="onPriority(item, $event)"
        >
          <option value="high">High</option>
          <option value="normal">Normal</option>
          <option value="low">Low</option>
        </select>
        <label class="mini-label">Limit KB/s</label>
        <input
          class="mini-input"
          type="number"
          min="0"
          step="64"
          placeholder="0"
          :value="item.speedLimitKbps ?? ''"
          title="Per-task speed limit (0 or empty = unlimited)"
          @change="onSpeed(item, $event)"
        />
        <span v-if="item.state === 'retrying'" class="retry-chip">
          Retry #{{ item.attempt ?? 0 }} in {{ retrySeconds(item) }}s
        </span>
      </div>

      <div
        v-if="item.message"
        class="item-msg"
        :class="item.state === 'error' ? 'error-text' : 'warn-text'"
      >
        <span v-if="item.errorCode" class="error-code">{{ item.errorCode }}</span>
        {{ item.message }}
      </div>
      <div v-if="item.quarantinedPath" class="item-msg error-text">
        Quarantined corrupt artifact: <span class="mono">{{ item.quarantinedPath }}</span>
      </div>
      <div v-if="item.outPath && item.state === 'completed'" class="out-path" :title="item.outPath">
        <span class="out-label">Saved:</span> <span class="mono">{{ item.outPath }}</span>
        <span v-if="item.verified" class="verified-chip" :title="item.sha256 || ''">SHA-256 verified</span>
      </div>
      <div v-if="revealMsg[item.id]" class="item-msg error-text">{{ revealMsg[item.id] }}</div>

      <div class="actions">
        <button
          v-if="['running', 'retrying', 'queued'].includes(item.state)"
          title="Pause job"
          @click="store.pause(item.id)"
        >
          Pause
        </button>
        <button v-if="item.state === 'paused'" title="Resume job" @click="store.resume(item.id)">Resume</button>
        <button
          v-if="['running', 'paused', 'retrying', 'queued'].includes(item.state)"
          title="Cancel job"
          @click="store.cancel(item.id)"
        >
          Cancel
        </button>
        <button
          v-if="['error', 'cancelled'].includes(item.state)"
          title="Retry - resumes from the journal when a partial download exists"
          @click="store.retry(item.id)"
        >
          Retry
        </button>
        <button
          v-if="canUpdateLink(item)"
          class="accent"
          title="Point this job at a fresh download URL"
          @click="store.openUpdateLink(item.id)"
        >
          Update Link
        </button>
        <button
          v-if="item.state === 'completed' && item.outPath"
          title="Open the folder containing the finished file"
          @click="openFolder(item)"
        >
          Open Folder
        </button>
        <button
          v-if="item.state === 'completed' && item.outPath"
          title="Copy the output path"
          @click="copyPath(item)"
        >
          {{ copied[item.id] ? "Copied" : "Copy Path" }}
        </button>
        <button class="danger" title="Remove from queue" @click="store.remove(item.id)">Remove</button>
      </div>
    </div>
  </div>
</template>
