<!--
  SPDX-License-Identifier: MIT
  Copyright (c) 2026 Moduka Mondal
  Developer by Moduka Mondal

  AboutModal - "About" dialog for Omni Portable Downloader.
  Surfaces the version, license, developer credit, repository, and all
  official author social handles:
    GitHub    https://github.com/ModukaMondal
    GitLab    https://gitlab.com/ModukaMondal
    X         https://x.com/ModukaMondal
    Facebook  https://www.facebook.com/moduka.mondal
    Instagram https://www.instagram.com/moduka_mondal
    Telegram  https://t.me/RullerModuka
    YouTube   https://www.youtube.com/channel/UCoqSRaXOVOrTrTglQrrE3IA
-->
<script setup lang="ts">
import { APP_INFO } from "../stores/queue";

const emit = defineEmits<{ (e: "close"): void }>();

const handles = APP_INFO.handles;
</script>

<template>
  <div class="modal-backdrop" @click.self="emit('close')">
    <div class="modal about-modal">
      <div class="about-head">
        <div class="about-logo" aria-hidden="true">
          <svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <path d="M12 3v12" />
            <path d="m7 11 5 5 5-5" />
            <path d="M4 19h16" />
          </svg>
        </div>
        <div>
          <h2>About Omni Portable Downloader</h2>
          <div class="about-version">Version {{ APP_INFO.version }} &middot; {{ APP_INFO.license }} License</div>
        </div>
      </div>

      <div class="about-grid about-facts">
        <div>Version</div><div>{{ APP_INFO.version }}</div>
        <div>License</div><div>{{ APP_INFO.license }} &copy; 2026 Moduka Mondal</div>
        <div>Developer</div><div>{{ APP_INFO.author }}</div>
        <div>Repository</div><div><a :href="APP_INFO.repo" target="_blank" rel="noreferrer">{{ APP_INFO.repo }}</a></div>
      </div>

      <h3 class="section-title">Connect with the developer</h3>
      <div class="handle-grid">
        <a
          v-for="(url, label) in handles"
          :key="label"
          class="handle-card"
          :href="url"
          target="_blank"
          rel="noreferrer"
        >
          <span class="handle-label">{{ label }}</span>
          <span class="handle-url">{{ url }}</span>
        </a>
      </div>

      <div class="disclaimer">
        Educational and authorized use only. You are responsible for ensuring your use of this
        software complies with all applicable copyright laws and the Terms of Service of every
        site you download from. The author and contributors do not host, distribute or endorse
        any copyrighted material. Use at your own risk.
      </div>

      <div class="actions">
        <button class="primary" @click="emit('close')">Close</button>
      </div>
    </div>
  </div>
</template>
