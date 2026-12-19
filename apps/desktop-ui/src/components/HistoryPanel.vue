<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useQueueStore } from "../stores/queue";

const store = useQueueStore();
const filter = ref<"all" | "completed">("all");
const revealMsg = ref<string | null>(null);
const copiedId = ref<string | null>(null);

const rows = computed(() => {
  const list = Array.isArray(store.history) ? store.history : [];
  const filtered = filter.value === "completed"
    ? list.filter((j) => j?.state === "completed")
    : list;
  return filtered.slice(0, 60);
});

function fmtBytes(n: number): string {
  const v = Number(n);
  if (!Number.isFinite(v) || v <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(v) / Math.log(1024)));
  return `${(v / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}
function fmtTime(sec: number): string {
  const n = Number(sec);
  if (!Number.isFinite(n) || n <= 0) return "";
  try {
    return new Date(n * 1000).toLocaleString();
  } catch {
    return "";
  }
}
function journalPath(j: any): string {
  return String(j?.output_path || "");
}
async function openFolder(j: any) {
  revealMsg.value = null;
  const res: any = await store.openFolder(journalPath(j));
  if (!res?.ok) revealMsg.value = res?.message || "Could not open the output folder.";
}
async function copyPath(j: any) {
  const ok = await store.copyPath(journalPath(j));
  if (ok) {
    copiedId.value = j.job_id;
    window.setTimeout(() => {
      if (copiedId.value === j.job_id) copiedId.value = null;
    }, 1500);
  }
}
async function clearOne(j: any) {
  await store.clearHistory(j.job_id);
}

onMounted(() => {
  void store.refreshHistory();
});
</script>

<template>
  <div class="panel history-panel">
    <div class="panel-head">
      <h3>History</h3>
      <span class="count-chip">{{ rows.length }}</span>
    </div>
    <div class="row-actions">
      <select v-model="filter" class="mini-select" aria-label="History filter">
        <option value="all">All journals</option>
        <option value="completed">Completed</option>
      </select>
      <button class="small" @click="store.refreshHistory()">Refresh</button>
    </div>
    <div v-if="revealMsg" class="inline-error">{{ revealMsg }}</div>
    <div v-if="rows.length === 0" class="empty-inline">
      No history yet. Finished downloads are listed here with their saved path.
    </div>
    <div v-for="j in rows" :key="j.job_id" class="history-item">
      <div class="torrent-row">
        <div class="torrent-source" :title="j.url">{{ j.output_filename || j.url }}</div>
        <span class="badge" :class="j.state">{{ j.state }}</span>
      </div>
      <div class="torrent-meta">
        <span>{{ j.kind }}</span>
        <span>{{ fmtBytes(j.total_bytes || j.downloaded_bytes) }}</span>
        <span v-if="j.verified === true" class="verified-chip">verified</span>
        <span v-if="j.verified === false" class="error-chip">unverified</span>
        <span v-if="j.updated_at">{{ fmtTime(j.updated_at) }}</span>
      </div>
      <div v-if="j.output_path" class="out-path" :title="j.output_path">
        <span class="mono">{{ j.output_path }}</span>
      </div>
      <div v-if="j.quarantined_path" class="item-msg error-text">
        Quarantined: <span class="mono">{{ j.quarantined_path }}</span>
      </div>
      <div v-if="j.error_code || j.message" class="torrent-msg">
        <span v-if="j.error_code" class="error-code">{{ j.error_code }}</span>
        {{ j.message }}
      </div>
      <div class="row-actions">
        <button
          v-if="journalPath(j)"
          class="small"
          title="Reveal the saved file in the system file manager"
          @click="openFolder(j)"
        >
          Open Folder
        </button>
        <button
          v-if="journalPath(j)"
          class="small"
          title="Copy the output path"
          @click="copyPath(j)"
        >
          {{ copiedId === j.job_id ? "Copied" : "Copy Path" }}
        </button>
        <button class="small danger-ghost" title="Remove this journal entry" @click="clearOne(j)">
          Forget
        </button>
      </div>
    </div>
  </div>
</template>
