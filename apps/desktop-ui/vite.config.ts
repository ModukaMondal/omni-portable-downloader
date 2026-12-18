import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

// Omni Portable Downloader - Vite config for the desktop UI.
// The Tauri dev server expects port 1420 and a clean HMR setup.
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "es2021",
    minify: "esbuild",
    sourcemap: false,
  },
});
