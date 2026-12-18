// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Moduka Mondal
// Developer by Moduka Mondal
//
// Omni Portable Downloader - desktop UI bootstrap.
// MIT licensed.

import { createApp } from "vue";
import { createPinia } from "pinia";
import App from "./App.vue";
import "./styles.css";

const app = createApp(App);
app.use(createPinia());
app.mount("#app");
