<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore } from "../stores/queue";
import { friendlyError } from "../utils/errors";

const emit = defineEmits<{ (e: "close"): void }>();
const store = useQueueStore();
const config = ref<any>(null);
const loading = ref(true);
const saving = ref(false);
const error = ref<string | null>(null);
const savedMsg = ref<string | null>(null);
let msgTimer: number | null = null;

function flash(msg: string) {
  savedMsg.value = msg;
  if (msgTimer !== null) window.clearTimeout(msgTimer);
  msgTimer = window.setTimeout(() => {
    savedMsg.value = null;
    msgTimer = null;
  }, 1800);
}

async function load() {
  loading.value = true;
  error.value = null;
  try {
    config.value = await invoke("ipc_get_config");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    loading.value = false;
  }
}

async function save() {
  if (!config.value) return;
  saving.value = true;
  error.value = null;
  try {
    const next = await invoke("ipc_set_config", { patch: config.value });
    config.value = next;
    store.applyConfig(next);
    flash("Saved (atomic flush).");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    saving.value = false;
  }
}

async function reset() {
  saving.value = true;
  error.value = null;
  try {
    const next = await invoke("ipc_reset_config");
    config.value = next;
    store.applyConfig(next);
    flash("Reset to defaults.");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    saving.value = false;
  }
}

onMounted(load);
onUnmounted(() => {
  if (msgTimer !== null) window.clearTimeout(msgTimer);
});
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('close')">
    <div class="modal settings-modal">
      <h2>Settings</h2>
      <div v-if="loading">Loading...</div>
      <div v-else-if="error && !config" class="inline-error">{{ error }}</div>
      <div v-else-if="config">
        <div class="field">
          <label>Download directory (relative to portable root)</label>
          <input v-model="config.download_directory" />
        </div>
        <div class="field">
          <label>Filename template</label>
          <input v-model="config.filename_template" />
        </div>
        <div class="field">
          <label class="check-label"><input type="checkbox" v-model="config.clipboard_watcher" /> Clipboard watcher (auto-paste supported URLs)</label>
        </div>
        <div class="field">
          <label>Default mode</label>
          <select v-model="config.default_mode">
            <option value="video">Video</option>
            <option value="audio">Audio</option>
          </select>
        </div>

        <h3>Video</h3>
        <div class="about-grid">
          <div class="field">
            <label>Container</label>
            <select v-model="config.video.container">
              <option v-for="c in ['mp4','mkv','webm','mov','avi']" :key="c" :value="c">{{ c.toUpperCase() }}</option>
            </select>
          </div>
          <div class="field">
            <label>Max resolution</label>
            <select v-model="config.video.resolution">
              <option v-for="r in ['best','2160','1440','1080','720','480','360','240','144']" :key="r" :value="r">{{ r }}</option>
            </select>
          </div>
          <div class="field span-2">
            <label class="check-label"><input type="checkbox" v-model="config.video.prefer_60fps" /> Prefer 60 fps</label>
          </div>
        </div>

        <h3>Audio</h3>
        <div class="about-grid">
          <div class="field">
            <label>Format</label>
            <select v-model="config.audio.format">
              <option v-for="f in ['mp3','wav','flac','m4a','aac','ogg','opus']" :key="f" :value="f">{{ f.toUpperCase() }}</option>
            </select>
          </div>
          <div class="field">
            <label>Bitrate (kbps)</label>
            <select v-model="config.audio.bitrate">
              <option v-for="b in ['320','256','192','128','96','64']" :key="b" :value="b">{{ b }}</option>
            </select>
          </div>
          <div class="field">
            <label>Sample rate</label>
            <select v-model.number="config.audio.sample_rate">
              <option v-for="r in [22050, 44100, 48000, 96000]" :key="r" :value="r">{{ r }} Hz</option>
            </select>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.audio.normalize_loudness" /> Normalize loudness</label>
          </div>
          <div class="field span-2">
            <label class="check-label"><input type="checkbox" v-model="config.audio.embed_thumbnail" /> Embed thumbnail</label>
          </div>
        </div>

        <h3>Engine</h3>
        <div class="about-grid">
          <div class="field">
            <label>Max concurrent jobs</label>
            <input v-model.number="config.engine.max_concurrent_jobs" type="number" min="1" max="16" />
          </div>
          <div class="field">
            <label>HTTP chunks per file</label>
            <input v-model.number="config.engine.http_chunks_per_file" type="number" min="1" max="32" />
          </div>
          <div class="field">
            <label>Speed limit (KB/s, 0 = unlimited)</label>
            <input v-model.number="config.engine.speed_limit_kbps" type="number" min="0" />
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.engine.torrent_enable_dht" /> Enable DHT for torrents</label>
          </div>
        </div>

        <h3>Sleep module</h3>
        <div class="about-grid">
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.sleep_module.enabled" /> Enabled by default</label>
          </div>
          <div class="field">
            <label>Countdown (seconds)</label>
            <input v-model.number="config.sleep_module.countdown_seconds" type="number" min="5" max="3600" />
          </div>
          <div class="field">
            <label>Trigger</label>
            <select v-model="config.sleep_module.trigger">
              <option value="on_queue_idle">On queue idle</option>
              <option value="after_complete">After complete</option>
              <option value="manual">Manual</option>
            </select>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.sleep_module.cancel_on_failure" /> Cancel on failure</label>
          </div>
        </div>
      </div>

      <div v-if="error && config" class="inline-error">{{ error }}</div>

      <div class="actions">
        <button :disabled="saving" @click="reset">Reset to defaults</button>
        <button @click="emit('close')">Close</button>
        <button class="primary" :disabled="saving || !config" @click="save">Save</button>
      </div>
      <div v-if="savedMsg" class="save-notice">{{ savedMsg }}</div>
    </div>
  </div>
</template>
