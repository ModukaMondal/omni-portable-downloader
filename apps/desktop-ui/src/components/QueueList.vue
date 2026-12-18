<script setup lang="ts">
import { useQueueStore } from "../stores/queue";
const store = useQueueStore();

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
      <div
        v-if="item.message"
        class="item-msg"
        :class="item.state === 'error' ? 'error-text' : 'warn-text'"
      >
        <span v-if="item.errorCode" class="error-code">{{ item.errorCode }}</span>
        {{ item.message }}
      </div>
      <div class="actions">
        <button v-if="item.state === 'running'" title="Pause job" @click="store.pause(item.id)">Pause</button>
        <button v-if="item.state === 'paused'" title="Resume job" @click="store.resume(item.id)">Resume</button>
        <button
          v-if="['running', 'paused'].includes(item.state)"
          title="Cancel job"
          @click="store.cancel(item.id)"
        >
          Cancel
        </button>
        <button
          v-if="['error', 'cancelled'].includes(item.state)"
          title="Retry with the same options"
          @click="store.retry(item.id)"
        >
          Retry
        </button>
        <button class="danger" title="Remove from queue" @click="store.remove(item.id)">Remove</button>
      </div>
    </div>
  </div>
</template>
