<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { useQueueStore, type SubmitOptions } from "./stores/queue";
import UrlBar from "./components/UrlBar.vue";
import QueueList from "./components/QueueList.vue";
import TorrentPanel from "./components/TorrentPanel.vue";
import Inspector from "./components/Inspector.vue";
import HistoryPanel from "./components/HistoryPanel.vue";
import DiagnosticsPanel from "./components/DiagnosticsPanel.vue";
import UpdateLinkModal from "./components/UpdateLinkModal.vue";
import Settings from "./components/Settings.vue";
import AboutModal from "./components/AboutModal.vue";
import FormatModal from "./components/FormatModal.vue";
import { normalizeUrl } from "./utils/url";

// Omni Portable Downloader 2.0.0 - root Vue shell.
// Developer by Moduka Mondal. MIT licensed.
const store = useQueueStore();
const url = ref("");
const diagnosticsOpen = ref(false);

const activeCount = computed(
  () => store.items.filter((i) => ["queued", "running", "paused", "retrying"].includes(i.state)).length,
);
const errorCount = computed(() => store.items.filter((i) => i.state === "error").length);
const doneCount = computed(() => store.items.filter((i) => i.state === "completed").length);

function onSubmit(u: string, opts?: SubmitOptions) {
  const clean = normalizeUrl(u);
  if (!clean) return;
  void store.submitFromUrl(clean, opts);
}

function onKey(e: KeyboardEvent) {
  // Ctrl+V paste-and-go is handled by UrlBar; here we wire global shortcuts.
  if (e.key === "Escape") {
    if (store.updateLinkModal.open) store.closeUpdateLink();
    else if (store.duplicatePrompt.open) store.cancelDuplicate();
    else if (store.formatModal.open) store.formatModal.open = false;
    else if (diagnosticsOpen.value) diagnosticsOpen.value = false;
    else if (store.settingsOpen) store.settingsOpen = false;
    else if (store.aboutOpen) store.aboutOpen = false;
  }
}

onMounted(async () => {
  window.addEventListener("keydown", onKey);
  try {
    await store.init();
  } catch {
    // Store init catches its own backend failures; the UI still runs with defaults.
  }
});
onUnmounted(() => {
  store.dispose();
  window.removeEventListener("keydown", onKey);
});
</script>

<template>
  <div class="app-shell">
    <header class="topbar">
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <path d="M12 3v12" />
            <path d="m7 11 5 5 5-5" />
            <path d="M4 19h16" />
          </svg>
        </span>
        <span class="brand-text">Omni Portable Downloader <small>v2.0.0</small></span>
      </div>
      <div class="spacer" />
      <div class="credit">Developer by Moduka Mondal &middot; MIT</div>
      <div class="topbar-actions">
        <button class="ghost" title="Engine diagnostics, logs and support export" @click="diagnosticsOpen = true">Diagnostics</button>
        <button class="ghost" title="Settings" @click="store.settingsOpen = true">Settings</button>
        <button class="ghost" title="About" @click="store.aboutOpen = true">About</button>
      </div>
    </header>

    <div class="main">
      <div class="left">
        <UrlBar v-model="url" @submit="onSubmit" />
        <QueueList />
      </div>
      <aside class="right">
        <TorrentPanel />
        <Inspector />
        <HistoryPanel />
      </aside>
    </div>

    <footer class="statusbar">
      <span class="status-chip"><span class="status-dot"></span> Portable mode</span>
      <span v-if="store.sleepArmed" class="status-chip warn">Sleep in {{ store.sleepRemaining ?? "..." }}s</span>
      <span v-else class="status-chip">Sleep module: idle</span>
      <span class="status-chip">{{ store.items.length }} job(s)</span>
      <span v-if="activeCount" class="status-chip accent">{{ activeCount }} active</span>
      <span v-if="errorCount" class="status-chip error">{{ errorCount }} failed</span>
      <span v-if="doneCount" class="status-chip success">{{ doneCount }} done</span>
      <span class="copyright">Copyright (c) 2026 Moduka Mondal</span>
    </footer>

    <AboutModal v-if="store.aboutOpen" @close="store.aboutOpen = false" />
    <Settings v-if="store.settingsOpen" @close="store.settingsOpen = false" />
    <DiagnosticsPanel v-if="diagnosticsOpen" @close="diagnosticsOpen = false" />
    <UpdateLinkModal />
    <FormatModal
      v-if="store.formatModal.open"
      :url="store.formatModal.url"
      :route="store.formatModal.route!"
      @close="store.formatModal.open = false"
    />
    <div v-if="store.duplicatePrompt.open" class="modal-backdrop" @click.self="store.cancelDuplicate()">
      <div class="modal duplicate-modal">
        <h2>Possible duplicate download</h2>
        <p>
          <strong>{{ store.duplicatePrompt.url }}</strong>
        </p>
        <div class="disclaimer">
          {{ store.duplicatePrompt.reason || "Matching URL or SHA-256 already exists in the journal" }}
          <span v-if="store.duplicatePrompt.jobId"> (job <span class="mono">{{ store.duplicatePrompt.jobId }}</span>)</span>.
        </div>
        <div class="actions">
          <button class="primary" @click="store.confirmDuplicate()">Queue anyway</button>
          <button @click="store.cancelDuplicate()">Cancel</button>
        </div>
      </div>
    </div>
  </div>
</template>
