<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { useQueueStore, type SubmitOptions } from "../stores/queue";
import { isPlausibleUrl, normalizeUrl } from "../utils/url";

const props = defineProps<{ modelValue: string }>();
const emit = defineEmits<{
  (e: "update:modelValue", v: string): void;
  (e: "submit", v: string, opts?: SubmitOptions): void;
}>();

const store = useQueueStore();
const inputEl = ref<HTMLInputElement | null>(null);
const invalid = ref(false);
const priority = ref<"high" | "normal" | "low">("normal");
const expectedSha = ref("");
const hashError = ref(false);
const showSha = ref(false);

function takeSha(): string | null {
  const sha = expectedSha.value.trim().toLowerCase();
  if (sha && !/^[0-9a-f]{64}$/.test(sha)) {
    hashError.value = true;
    showSha.value = true;
    return null;
  }
  hashError.value = false;
  return sha;
}

function submit() {
  const raw = props.modelValue;
  const clean = normalizeUrl(raw);
  if (!clean || !isPlausibleUrl(clean)) {
    invalid.value = raw.trim().length > 0;
    if (!raw.trim()) emit("update:modelValue", "");
    return;
  }
  const sha = takeSha();
  if (sha === null) return;
  invalid.value = false;
  const opts: SubmitOptions = { priority: priority.value };
  if (sha) opts.expectedSha256 = sha;
  emit("update:modelValue", clean);
  emit("submit", clean, opts);
  emit("update:modelValue", "");
}

function onInput(e: Event) {
  const el = e.target as HTMLInputElement;
  const raw = el.value;
  const clean = normalizeUrl(raw);
  if (clean !== raw) el.value = clean;
  invalid.value = false;
  emit("update:modelValue", clean);
}

function isOtherEditable(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el) return false;
  if (el === inputEl.value) return false;
  return el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable;
}

function onPaste(e: ClipboardEvent) {
  // If clipboard watcher is on, auto-paste-and-submit supported link kinds.
  if (!store.clipboardWatcher) return;
  if (isOtherEditable(e.target)) return; // let Settings etc. paste normally
  const text = e.clipboardData?.getData("text") ?? "";
  const clean = normalizeUrl(text);
  if (!clean || !isPlausibleUrl(clean)) return;
  // Own the paste completely: preventDefault stops the browser from
  // appending the clipboard text to whatever is already in the input.
  // The old setTimeout + native-paste path glued URL+URL together.
  const sha = takeSha();
  if (sha === null) return;
  e.preventDefault();
  invalid.value = false;
  const opts: SubmitOptions = { priority: priority.value };
  if (sha) opts.expectedSha256 = sha;
  emit("update:modelValue", clean);
  emit("submit", clean, opts);
  emit("update:modelValue", "");
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Enter") {
    e.preventDefault();
    submit();
  }
}

async function onMode(e: Event) {
  const mode = (e.target as HTMLSelectElement).value === "audio" ? "audio" : "video";
  await store.setDefaultMode(mode);
}

onMounted(() => {
  window.addEventListener("paste", onPaste as any);
  const dp = store.config?.engine?.default_priority;
  if (dp === "high" || dp === "normal" || dp === "low") priority.value = dp;
});
onUnmounted(() => window.removeEventListener("paste", onPaste as any));
</script>

<template>
  <div class="urlbar-wrap">
    <div class="urlbar" :class="{ invalid }">
      <input
        ref="inputEl"
        :value="modelValue"
        @input="onInput"
        @keydown="onKeydown"
        placeholder="Paste a video, audio, direct file, .torrent or magnet:? link..."
        autofocus
      />
      <select class="mode-select" :value="store.defaultMode" aria-label="Default mode" @change="onMode">
        <option value="video">Video</option>
        <option value="audio">Audio</option>
      </select>
      <select v-model="priority" class="mode-select" aria-label="Priority lane" title="Scheduler priority lane">
        <option value="high">High</option>
        <option value="normal">Normal</option>
        <option value="low">Low</option>
      </select>
      <button
        type="button"
        class="sha-toggle"
        :class="{ active: showSha || !!expectedSha.trim() }"
        :aria-expanded="showSha"
        title="Expected SHA-256 (optional) - verify the download against a known hash"
        @click="showSha = !showSha"
      >
        SHA-256
      </button>
      <button class="primary" @click="submit">Add</button>
    </div>
    <div v-if="showSha || hashError" class="urlbar-extra">
      <input
        v-model="expectedSha"
        class="sha-input mono"
        :class="{ 'input-error': hashError }"
        placeholder="Expected SHA-256 (optional - verified after download)"
        spellcheck="false"
      />
      <span v-if="hashError" class="inline-error">Expected SHA-256 must be 64 hex characters.</span>
    </div>
  </div>
</template>
