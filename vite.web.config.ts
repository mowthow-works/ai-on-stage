import { defineConfig } from "vite";

export default defineConfig({
  root: "ui/web",
  worker: { format: "es" },
  publicDir: "../public",
  build: { outDir: "../../dist-web", emptyOutDir: true, target: "es2022" },
});
