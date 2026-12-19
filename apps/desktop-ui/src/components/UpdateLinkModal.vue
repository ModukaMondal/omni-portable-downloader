<script setup lang="ts">
import { computed, ref } from "vue";
import { useQueueStore } from "../stores/queue";

const store = useQueueStore();
const confirmingOverwrite = ref(false);

const m = computed(() => store.updateLinkModal);
const isHttp = computed(() => m.value.route === "direct_chunked_http");
const probe = computed(() => m.value.probe as any | null);
const mismatch = computed(() => !!probe.value && probe.value.compatible === false);
const canResume = computed(() => !!probe.value && probe.value.can_resume === true);

function fmtBytes(n: number): string {
  const v = Number(n);
  if (!Number.isFinite(v) || v <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(v) / Math.log(1024)));
  return `${(v / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

async function probeLink() {
  confirmingOverwrite.value = false;
  await store.probeUpdateLink(m.value.newUrl);
}

async function apply(mode?: "resume" | "fresh" | "overwrite") {
  if (mode === "overwrite" && !confirmingOverwrite.value) {
    confirmingOverwrite.value = true;
    return;
  }
  confirmingOverwrite.value = false;
  await store.applyUpdateLink(mode);
}
</script>

<template>
  <div v-if="m.open" class="modal-backdrop" @click.self="store.closeUpdateLink()">
    <div class="modal update-link-modal">
      <h2>Update Download Link</h2>
      <div class="field">
        <label>Current link ({{ m.route }})</label>
        <input :value="m.url" readonly class="mono" />
      </div>
      <div class="field">
        <label>New URL</label>
        <input
          v-model="m.newUrl"
          placeholder="https://... fresh download link or magnet"
          @keydown.enter="probeLink"
        />
      </div>
      <div class="row-actions">
        <button :disabled="m.busy" @click="probeLink">
          {{ m.busy ? "Probing..." : "Probe link" }}
        </button>
        <button class="small" @click="store.closeUpdateLink()">Cancel</button>
      </div>

      <div v-if="m.error" class="inline-error">{{ m.error }}</div>

      <div v-if="probe" class="inspector-result">
        <div class="row">
          <label>Compatible</label>
          <span class="val" :class="probe.compatible ? 'ok-text' : 'error-text'">
            {{ probe.compatible ? "yes" : "no - different file" }}
          </span>
        </div>
        <div v-if="isHttp" class="row">
          <label>Can resume partial</label>
          <span class="val">{{ probe.can_resume ? "yes" : "no" }}</span>
        </div>
        <div v-if="isHttp" class="row">
          <label>Range support</label>
          <span class="val">{{ probe.range_supported ? "yes" : "no" }}</span>
        </div>
        <div v-if="isHttp && probe.previous_total_bytes" class="row">
          <label>Previous size</label>
          <span class="val">{{ fmtBytes(probe.previous_total_bytes) }}</span>
        </div>
        <div v-if="isHttp && probe.new_total_bytes" class="row">
          <label>New size</label>
          <span class="val">{{ fmtBytes(probe.new_total_bytes) }}</span>
        </div>
        <div v-if="probe.reason" class="row">
          <label>Detail</label>
          <span class="val break">{{ probe.reason }}</span>
        </div>
      </div>

      <div v-if="mismatch && isHttp" class="disclaimer">
        The new link does not match the existing partial download
        ({{ probe?.reason || "size/range mismatch" }}). Choose how to continue:
        <strong>Download fresh</strong> keeps the old file untouched and saves the new one under a separate name,
        or <strong>Overwrite existing</strong> replaces the old output. Both require explicit confirmation.
      </div>

      <div class="actions">
        <template v-if="isHttp">
          <button
            class="primary"
            :disabled="m.busy || !canResume"
            title="Keep the partial chunks and resume from the new URL"
            @click="apply('resume')"
          >
            Resume partial
          </button>
          <button :disabled="m.busy || !m.newUrl" @click="apply('fresh')">Download fresh</button>
          <button
            class="danger"
            :disabled="m.busy || !m.newUrl"
            @click="apply('overwrite')"
          >
            {{ confirmingOverwrite ? "Confirm overwrite" : "Overwrite existing" }}
          </button>
        </template>
        <template v-else>
          <button
            class="primary"
            :disabled="m.busy || !m.newUrl || (probe && probe.valid === false)"
            @click="apply()"
          >
            Update link &amp; re-run
          </button>
        </template>
      </div>
    </div>
  </div>
</template>
