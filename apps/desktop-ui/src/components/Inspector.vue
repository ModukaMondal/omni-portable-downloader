<script setup lang="ts">
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore } from "../stores/queue";
import { friendlyError } from "../utils/errors";

const store = useQueueStore();
const path = ref("");
const result = ref<any>(null);
const portability = ref<any>(null);
const error = ref<string | null>(null);
const sleepError = ref<string | null>(null);
const inspecting = ref(false);
const verifying = ref(false);

async function inspect() {
  const target = path.value.trim();
  error.value = null;
  if (!target) {
    error.value = "Enter a file path first.";
    return;
  }
  inspecting.value = true;
  try {
    result.value = await invoke("ipc_inspect_file", { path: target });
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    inspecting.value = false;
  }
}

async function verifyPortability() {
  error.value = null;
  verifying.value = true;
  try {
    portability.value = await invoke("ipc_verify_portability");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    verifying.value = false;
  }
}

async function armSleep(seconds: number) {
  sleepError.value = null;
  try {
    await store.armSleep(seconds);
  } catch (e) {
    sleepError.value = friendlyError(e);
  }
}

async function cancelSleep() {
  sleepError.value = null;
  try {
    await store.cancelSleep();
  } catch (e) {
    sleepError.value = friendlyError(e);
  }
}
</script>

<template>
  <div class="panel inspector-panel">
    <h3>File Inspector</h3>
    <input v-model="path" placeholder="/path/to/file" @keydown.enter="inspect" />
    <div class="row-actions">
      <button :disabled="inspecting" @click="inspect">{{ inspecting ? "Inspecting..." : "Inspect" }}</button>
      <button :disabled="verifying" @click="verifyPortability">
        {{ verifying ? "Verifying..." : "Verify portability" }}
      </button>
    </div>
    <div v-if="error" class="inline-error">{{ error }}</div>
    <div v-else-if="result" class="inspector-result">
      <div class="row"><label>Size</label><span class="val">{{ result.size }} B</span></div>
      <div class="row"><label>SHA-256</label><span class="val break">{{ result.sha256 }}</span></div>
      <div class="row"><label>Header</label><span class="val break">{{ result.header_hex }}</span></div>
      <div class="row"><label>Kind</label><span class="val">{{ result.detected_kind }}</span></div>
    </div>

    <div v-if="portability" class="inspector-result">
      <div class="row">
        <label>Portable root</label>
        <span class="val break">{{ portability.portable_root }}</span>
      </div>
      <div class="row">
        <label>Status</label>
        <span class="val" :class="portability.ok ? 'ok-text' : 'error-text'">
          {{ portability.ok ? "clean" : "issues found" }}
        </span>
      </div>
      <ul v-if="portability.issues && portability.issues.length" class="issue-list">
        <li v-for="(i, idx) in portability.issues" :key="idx">{{ i }}</li>
      </ul>
    </div>
  </div>

  <div class="panel sleep-panel">
    <h3>Sleep module</h3>
    <div v-if="store.sleepArmed" class="sleep-armed">
      Suspending in <strong>{{ store.sleepRemaining ?? "..." }}s</strong>
      <button class="small" @click="cancelSleep">Cancel</button>
    </div>
    <div v-else class="sleep-idle">
      Disabled by default. Arms a 45s countdown on demand.
    </div>
    <div v-if="sleepError" class="inline-error">{{ sleepError }}</div>
    <div class="row-actions">
      <button @click="armSleep(45)">Arm 45s countdown</button>
    </div>
  </div>
</template>
