import { defineConfig } from "vite";

export default defineConfig({
  root: "ui",
  worker: { format: "es" },
  resolve: {
    alias: [{ find: /^\.\.?\/platform\/desktop$/, replacement: "/web/platform.ts" }],
  },
  plugins: [{
    name: "exclude-desktop-runtime",
    generateBundle() {
      for (const id of this.getModuleIds()) {
        if (id.includes("@tauri-apps")) this.error("Tauri dependency in Web build: " + id);
      }
    },
  }],
  build: {
    outDir: "../dist-web", emptyOutDir: true, target: "es2022",
    rollupOptions: { input: ["ui/web/index.html", "ui/index.html"] },
  },
});
