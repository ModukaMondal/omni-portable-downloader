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
const pathsInfo = ref<any>(null);
const profiles = ref<any[]>([]);
const localeList = ref<string[]>([]);
const profileMsg = ref<string | null>(null);
const importText = ref("");
const importName = ref("");
const exportInfo = ref<any>(null);
let msgTimer: number | null = null;

function flash(msg: string) {
  savedMsg.value = msg;
  if (msgTimer !== null) window.clearTimeout(msgTimer);
  msgTimer = window.setTimeout(() => {
    savedMsg.value = null;
    msgTimer = null;
  }, 2200);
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
  await Promise.all([loadPaths(), loadProfiles(), loadLocales()]);
}

async function loadPaths() {
  try {
    pathsInfo.value = await invoke<any>("ipc_paths_info");
  } catch {
    pathsInfo.value = null;
  }
}

async function loadProfiles() {
  try {
    const list = await invoke<any[]>("ipc_profiles_list");
    profiles.value = Array.isArray(list) ? list : [];
  } catch {
    profiles.value = [];
  }
}

async function loadLocales() {
  try {
    const list = await invoke<string[]>("ipc_locale_list");
    localeList.value = Array.isArray(list) ? list : [];
    const cur = config.value?.locale || "en";
    if (!localeList.value.includes(cur)) localeList.value.push(cur);
  } catch {
    localeList.value = [];
  }
}

async function save() {
  if (!config.value) return;
  saving.value = true;
  error.value = null;
  try {
    const next = await invoke<any>("ipc_set_config", { patch: config.value });
    config.value = next;
    store.applyConfig(next);
    await store.loadLocale(next.locale);
    await loadPaths();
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
    const next = await invoke<any>("ipc_reset_config");
    config.value = next;
    store.applyConfig(next);
    await loadPaths();
    flash("Reset to defaults.");
  } catch (e) {
    error.value = friendlyError(e);
  } finally {
    saving.value = false;
  }
}

async function browseFolder() {
  if (!config.value) return;
  error.value = null;
  try {
    const picked = await invoke<string | null>("ipc_pick_folder", {
      title: "Choose download folder",
      initial: config.value.download_directory || null,
    });
    if (picked) {
      config.value.download_directory = picked;
      const next = await invoke<any>("ipc_set_config", { patch: { download_directory: picked } });
      config.value = next;
      store.applyConfig(next);
      await loadPaths();
      flash("Download directory updated.");
    }
  } catch (e) {
    error.value = friendlyError(e);
  }
}

async function resetDownloadDir() {
  if (!config.value) return;
  error.value = null;
  try {
    const next = await invoke<any>("ipc_reset_download_dir");
    config.value = next;
    store.applyConfig(next);
    await loadPaths();
    flash("Download directory reset to ./data/downloads.");
  } catch (e) {
    error.value = friendlyError(e);
  }
}

async function applyProfile(name: string) {
  profileMsg.value = null;
  error.value = null;
  try {
    const next = await invoke<any>("ipc_profile_apply", { name, patch: null });
    config.value = next;
    store.applyConfig(next);
    await loadPaths();
    profileMsg.value = `Applied profile: ${name}`;
  } catch (e) {
    profileMsg.value = friendlyError(e);
  }
}

async function importProfile() {
  profileMsg.value = null;
  if (!importText.value.trim()) {
    profileMsg.value = "Paste a JSON or YAML profile manifest first.";
    return;
  }
  try {
    const next = await invoke<any>("ipc_profile_import", {
      content: importText.value,
      name: importName.value.trim() || null,
      save: true,
    });
    config.value = next;
    store.applyConfig(next);
    await loadProfiles();
    await loadPaths();
    profileMsg.value = "Profile imported and applied.";
  } catch (e) {
    profileMsg.value = friendlyError(e);
  }
}

async function exportProfile(current: boolean, format: "json" | "yaml") {
  profileMsg.value = null;
  exportInfo.value = null;
  try {
    const info = await invoke<any>("ipc_profile_export", {
      name: current ? null : (config.value?.active_profile || "low_data"),
      format,
      currentConfig: current,
    });
    exportInfo.value = info;
    profileMsg.value = `Exported ${info.format} profile to ${info.path}`;
  } catch (e) {
    profileMsg.value = friendlyError(e);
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
          <label>Download directory (relative to portable root, absolute drive/mount path, or external volume)</label>
          <div class="row-actions">
            <input v-model="config.download_directory" class="grow" placeholder="./data/downloads or D:\Media or /mnt/storage/Videos" />
            <button type="button" @click="browseFolder">Browse...</button>
            <button type="button" @click="resetDownloadDir">Reset to Portable Default</button>
          </div>
          <div v-if="pathsInfo" class="path-info">
            <div><strong>Resolved:</strong> <span class="mono">{{ pathsInfo.resolved }}</span></div>
            <div>
              {{ pathsInfo.external ? "External/absolute path" : "Portable relative path" }} &middot;
              {{ pathsInfo.exists ? "exists" : "will be created" }} &middot;
              {{ pathsInfo.writable ? "writable" : "not writable" }} &middot;
              {{ pathsInfo.same_mount_as_root ? "same mount as root (fast atomic rename)" : "different mount (same-drive staging before atomic move)" }}
            </div>
            <div class="dim">{{ pathsInfo.staging_hint }}</div>
          </div>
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
        <div class="about-grid">
          <div class="field">
            <label>Default priority lane</label>
            <select v-model="config.engine.default_priority">
              <option value="high">High</option>
              <option value="normal">Normal</option>
              <option value="low">Low</option>
            </select>
          </div>
          <div class="field">
            <label>Locale</label>
            <select v-model="config.locale">
              <option v-for="l in (localeList.length ? localeList : ['en'])" :key="l" :value="l">{{ l }}</option>
            </select>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.duplicate_warning" /> Warn on duplicate URL / SHA-256 before queueing</label>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.post_download_verify" /> Verify SHA-256 after every download (quarantine corrupt output)</label>
          </div>
          <div class="field">
            <label>Max retry attempts (1-10)</label>
            <input v-model.number="config.retry_max_attempts" type="number" min="1" max="10" />
          </div>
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
            <label>Global speed limit (KB/s, 0 = unlimited)</label>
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
            <label>Action</label>
            <select v-model="config.sleep_module.action">
              <option value="sleep">Sleep</option>
              <option value="hibernate">Hibernate</option>
              <option value="shutdown">Shut down</option>
            </select>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.sleep_module.cancel_on_failure" /> Cancel on failure</label>
          </div>
          <div class="field">
            <label class="check-label"><input type="checkbox" v-model="config.sleep_module.require_all_verified" /> Only run when every completed job is verified</label>
          </div>
        </div>

        <h3>Profiles</h3>
        <div class="row-actions">
          <button
            v-for="p in profiles"
            :key="p.name"
            type="button"
            class="small"
            :title="p.description"
            @click="applyProfile(p.name)"
          >
            Apply {{ p.title || p.name }}
          </button>
        </div>
        <div class="field">
          <label>Import profile manifest (JSON or YAML)</label>
          <div class="row-actions">
            <input v-model="importName" placeholder="name (optional)" />
            <button type="button" class="small" @click="importProfile">Import &amp; apply</button>
            <button type="button" class="small" @click="exportProfile(false, 'json')">Export active JSON</button>
            <button type="button" class="small" @click="exportProfile(false, 'yaml')">Export active YAML</button>
            <button type="button" class="small" @click="exportProfile(true, 'json')">Export current config</button>
          </div>
          <textarea v-model="importText" rows="4" class="mono" spellcheck="false" placeholder='{"name":"my_profile","patch":{"engine":{"speed_limit_kbps":1024}}}'></textarea>
        </div>
        <div v-if="profileMsg" class="path-info">{{ profileMsg }}</div>
        <div v-if="exportInfo" class="path-info">
          <div><strong>Export:</strong> <span class="mono">{{ exportInfo.path }}</span></div>
          <div class="mono dim">sha256: {{ exportInfo.sha256 }} ({{ exportInfo.bytes }} B)</div>
          <div class="row-actions">
            <button class="small" type="button" @click="store.openFolder(exportInfo.path)">Open Folder</button>
            <button class="small" type="button" @click="store.copyPath(exportInfo.path)">Copy Path</button>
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
