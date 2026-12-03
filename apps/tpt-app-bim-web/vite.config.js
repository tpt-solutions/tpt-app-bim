// SPDX-License-Identifier: MIT OR Apache-2.0
import { defineConfig } from "vite";

// In development, /api and /health go to the local server (cargo run -p tpt-app-bim-server).
export default defineConfig({
  server: {
    proxy: {
      "/api": { target: "http://127.0.0.1:8080", ws: true },
      "/health": "http://127.0.0.1:8080",
    },
  },
  build: {
    target: "es2022",
  },
});
