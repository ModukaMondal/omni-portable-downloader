<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { useQueueStore } from "../stores/queue";
import { isPlausibleUrl, normalizeUrl } from "../utils/url";

const props = defineProps<{ modelValue: string }>();
const emit = defineEmits<{
  (e: "update:modelValue", v: string): void;
  (e: "submit", v: string): void;
}>();

const store = useQueueStore();
const inputEl = ref<HTMLInputElement | null>(null);
const invalid = ref(false);

function submit() {
  const raw = props.modelValue;
  const clean = normalizeUrl(raw);
  if (!clean || !isPlausibleUrl(clean)) {
    invalid.value = raw.trim().length > 0;
    if (!raw.trim()) emit("update:modelValue", "");
    return;
  }
  invalid.value = false;
  emit("update:modelValue", clean);
  emit("submit", clean);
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
  e.preventDefault();
  invalid.value = false;
  emit("update:modelValue", clean);
  emit("submit", clean);
  emit("update:modelValue", "");
}

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Enter") {
    e.preventDefault();
    submit();
  }
}

onMounted(() => window.addEventListener("paste", onPaste as any));
onUnmounted(() => window.removeEventListener("paste", onPaste as any));
</script>

<template>
  <div class="urlbar" :class="{ invalid }">
    <input
      ref="inputEl"
      :value="modelValue"
      @input="onInput"
      @keydown="onKeydown"
      placeholder="Paste a video, audio, direct file, .torrent or magnet:? link..."
      autofocus
    />
    <select v-model="store.defaultMode" class="mode-select" aria-label="Default mode">
      <option value="video">Video</option>
      <option value="audio">Audio</option>
    </select>
    <button class="primary" @click="submit">Add</button>
  </div>
</template>
