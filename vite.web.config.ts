import { defineConfig } from "vite";

export default defineConfig({
  root: "ui/web",
  publicDir: "../public",
  build: { outDir: "../../dist-web", emptyOutDir: true, target: "es2022" },
});
