<script setup lang="ts">
import { onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore } from "../stores/queue";
import { friendlyError } from "../utils/errors";

const store = useQueueStore();
const path = ref("");
const result = ref<any>(null);
const portability = ref<any>(null);
const error = ref<string | null>(null);
const sleepError = ref<string | null>(null);
const presetError = ref<string | null>(null);
const verifyResult = ref<any>(null);
const presetResult = ref<any>(null);
const inspecting = ref(false);
const verifying = ref(false);
const presetBusy = ref(false);
const sleepSeconds = ref(45);
const sleepAction = ref<"sleep" | "hibernate" | "shutdown">("sleep");

const presets: Array<{ id: string; label: string }> = [
  { id: "remux_mp4", label: "Remux MP4" },
  { id: "remux_mkv", label: "Remux MKV" },
  { id: "audio_mp3", label: "Extract MP3" },
  { id: "audio_wav", label: "Extract WAV" },
  { id: "audio_flac", label: "Extract FLAC" },
  { id: "audio_aac", label: "Extract AAC" },
  { id: "metadata_strip", label: "Strip metadata" },
  { id: "subtitle_srt", label: "Subtitles -> SRT" },
];

onMounted(() => {
  const sm = store.config?.sleep_module;
  if (sm) {
    if (["sleep", "hibernate", "shutdown"].includes(sm.action)) sleepAction.value = sm.action;
    if (Number.isFinite(Number(sm.countdown_seconds))) sleepSeconds.value = Number(sm.countdown_seconds);
  }
});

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

async function verifyFile() {
  const target = path.value.trim();
  error.value = null;
  verifyResult.value = null;
  if (!target) {
    error.value = "Enter a file path first.";
    return;
  }
  try {
    verifyResult.value = await invoke<any>("ipc_verify_file", { path: target, expectedSha256: null });
  } catch (e) {
    error.value = friendlyError(e);
  }
}

async function runPreset(preset: string) {
  const target = path.value.trim();
  presetError.value = null;
  presetResult.value = null;
  if (!target) {
    presetError.value = "Enter a file path first.";
    return;
  }
  presetBusy.value = true;
  try {
    presetResult.value = await invoke<any>("ipc_ffmpeg_preset", {
      input: target,
      preset,
      outputDir: null,
    });
  } catch (e) {
    presetError.value = friendlyError(e);
  } finally {
    presetBusy.value = false;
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
    await invoke("ipc_set_config", {
      patch: { sleep_module: { action: sleepAction.value } },
    });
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
    <input v-model="path" placeholder="/path/to/file or drag result path" @keydown.enter="inspect" />
    <div class="row-actions">
      <button :disabled="inspecting" @click="inspect">{{ inspecting ? "Inspecting..." : "Inspect" }}</button>
      <button :disabled="verifying" @click="verifyPortability">
        {{ verifying ? "Verifying..." : "Verify portability" }}
      </button>
      <button title="Compute SHA-256 and confirm the file is readable" @click="verifyFile">SHA-256</button>
    </div>
    <div v-if="error" class="inline-error">{{ error }}</div>
    <div v-else-if="result" class="inspector-result">
      <div class="row"><label>Size</label><span class="val">{{ result.size }} B</span></div>
      <div class="row"><label>SHA-256</label><span class="val break">{{ result.sha256 }}</span></div>
      <div class="row"><label>Header</label><span class="val break">{{ result.header_hex }}</span></div>
      <div class="row"><label>Kind</label><span class="val">{{ result.detected_kind }}</span></div>
    </div>
    <div v-if="verifyResult" class="inspector-result">
      <div class="row"><label>Verified</label><span class="val" :class="verifyResult.verified ? 'ok-text' : 'error-text'">{{ verifyResult.verified ? "yes" : "quarantined / mismatch" }}</span></div>
      <div class="row"><label>SHA-256</label><span class="val break">{{ verifyResult.sha256 }}</span></div>
      <div v-if="verifyResult.quarantined_path" class="row"><label>Quarantine</label><span class="val break">{{ verifyResult.quarantined_path }}</span></div>
    </div>

    <div class="section-title">FFmpeg presets (one click)</div>
    <div class="preset-grid">
      <button
        v-for="p in presets"
        :key="p.id"
        class="small"
        :disabled="presetBusy"
        @click="runPreset(p.id)"
      >
        {{ p.label }}
      </button>
    </div>
    <div v-if="presetError" class="inline-error">{{ presetError }}</div>
    <div v-if="presetResult" class="inspector-result">
      <div class="row"><label>Preset</label><span class="val">{{ presetResult.preset }}</span></div>
      <div class="row"><label>Output</label><span class="val break mono">{{ presetResult.output }}</span></div>
      <div class="row"><label>Size</label><span class="val">{{ presetResult.bytes }} B</span></div>
      <div class="row-actions">
        <button class="small" @click="store.openFolder(presetResult.output)">Open Folder</button>
        <button class="small" @click="store.copyPath(presetResult.output)">Copy Path</button>
      </div>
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
      Power action ({{ sleepAction }}) in <strong>{{ store.sleepRemaining ?? "..." }}s</strong>
      <button class="small" @click="cancelSleep">Cancel</button>
    </div>
    <div v-else class="sleep-idle">
      Disabled by default. Arms a 45s countdown on demand (verified jobs only when required).
    </div>
    <div v-if="sleepError" class="inline-error">{{ sleepError }}</div>
    <div class="sleep-controls">
      <label class="mini-label">Action</label>
      <select v-model="sleepAction" class="mini-select" aria-label="Power action">
        <option value="sleep">Sleep</option>
        <option value="hibernate">Hibernate</option>
        <option value="shutdown">Shutdown</option>
      </select>
      <label class="mini-label">Seconds</label>
      <input v-model.number="sleepSeconds" class="mini-input" type="number" min="5" max="3600" />
    </div>
    <div class="row-actions">
      <button @click="armSleep(sleepSeconds)">Arm {{ sleepSeconds }}s countdown</button>
    </div>
  </div>
</template>
