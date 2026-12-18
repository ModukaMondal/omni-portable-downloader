<script setup lang="ts">
import { ref, watch, onMounted } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { useQueueStore, type Route } from "../stores/queue";
import { friendlyError } from "../utils/errors";

const props = defineProps<{ url: string; route: Route }>();
const emit = defineEmits<{ (e: "close"): void }>();
const store = useQueueStore();

interface Format {
  format_id: string;
  ext: string;
  resolution: string;
  fps: number | null;
  vcodec: string | null;
  acodec: string | null;
  abr: number | null;
  filesize: number | null;
}

const mode = ref<"video" | "audio">(store.defaultMode);
const container = ref("mp4");
const resolution = ref("1080");
const prefer60fps = ref(true);
const audioFormat = ref("mp3");
const audioBitrate = ref("320");
const normalizeLoudness = ref(false);
const embedThumbnail = ref(true);
const trimStart = ref("");
const trimEnd = ref("");
const probing = ref(false);
const probe = ref<{ title: string | null; thumbnail: string | null; duration: number | null; formats: Format[] } | null>(null);
const error = ref<string | null>(null);

const resolutions = ["best", "1440", "1080", "720", "480", "360", "240", "144"];
const containers = ["mp4", "mkv", "webm", "mov", "avi"];
const audioFormats = ["mp3", "wav", "flac", "m4a", "aac", "ogg", "opus"];
const audioBitrates = ["320", "256", "192", "128", "96", "64"];

async function doProbe() {
  probing.value = true;
  error.value = null;
  try {
    probe.value = await invoke("ipc_media_probe", { url: props.url });
  } catch (e: any) {
    error.value = friendlyError(e);
  } finally {
    probing.value = false;
  }
}

function start() {
  void store.submitMedia(props.url, {
    mode: mode.value,
    container: container.value,
    resolution: resolution.value,
    prefer60fps: prefer60fps.value,
    audioFormat: audioFormat.value,
    audioBitrate: audioBitrate.value,
    trimStart: trimStart.value || undefined,
    trimEnd: trimEnd.value || undefined,
    normalizeLoudness: normalizeLoudness.value,
    embedThumbnail: embedThumbnail.value,
  });
  emit("close");
}

onMounted(doProbe);
watch(() => props.url, doProbe);
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('close')">
    <div class="modal">
      <h2>Format &amp; Quality</h2>
      <div v-if="probing">Probing...</div>
      <div v-else-if="error" class="disclaimer">Probe failed: {{ error }}. You can still submit with manual options.</div>
      <div v-else-if="probe?.title" class="field">
        <label>Detected title</label>
        <input :value="probe.title" readonly />
      </div>

      <div class="field">
        <label>Mode</label>
        <div style="display:flex; gap:8px">
          <button :class="{ primary: mode === 'video' }" @click="mode = 'video'">Video</button>
          <button :class="{ primary: mode === 'audio' }" @click="mode = 'audio'">Audio</button>
        </div>
      </div>

      <div v-if="mode === 'video'" class="about-grid">
        <div class="field">
          <label>Container</label>
          <select v-model="container">
            <option v-for="c in containers" :key="c" :value="c">{{ c.toUpperCase() }}</option>
          </select>
        </div>
        <div class="field">
          <label>Max resolution</label>
          <select v-model="resolution">
            <option v-for="r in resolutions" :key="r" :value="r">{{ r === "best" ? "Best available (up to 4K)" : r + "p" }}</option>
          </select>
        </div>
        <div class="field" style="grid-column: span 2">
          <label><input type="checkbox" v-model="prefer60fps" /> Prefer 60 fps when available</label>
        </div>
      </div>

      <div v-else class="about-grid">
        <div class="field">
          <label>Audio format</label>
          <select v-model="audioFormat">
            <option v-for="f in audioFormats" :key="f" :value="f">{{ f.toUpperCase() }}</option>
          </select>
        </div>
        <div class="field">
          <label>Bitrate (kbps)</label>
          <select v-model="audioBitrate">
            <option v-for="b in audioBitrates" :key="b" :value="b">{{ b }} kbps</option>
          </select>
        </div>
        <div class="field" style="grid-column: span 2">
          <label><input type="checkbox" v-model="normalizeLoudness" /> Normalize loudness (EBU R128 / loudnorm)</label>
        </div>
        <div class="field" style="grid-column: span 2">
          <label><input type="checkbox" v-model="embedThumbnail" /> Embed cover art / thumbnail</label>
        </div>
      </div>

      <div class="about-grid">
        <div class="field">
          <label>Trim start (HH:MM:SS or seconds)</label>
          <input v-model="trimStart" placeholder="00:00:00" />
        </div>
        <div class="field">
          <label>Trim end (HH:MM:SS or seconds)</label>
          <input v-model="trimEnd" placeholder="00:00:00" />
        </div>
      </div>

      <div class="disclaimer">
        Educational and authorized use only. Respect copyright law and the Terms of Service of every
        site you download from. You are responsible for what you fetch.
      </div>

      <div class="actions">
        <button @click="emit('close')">Cancel</button>
        <button class="primary" @click="start">Start download</button>
      </div>
    </div>
  </div>
</template>
