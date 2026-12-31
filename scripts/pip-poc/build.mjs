import { build } from "vite";
import { readFileSync } from "node:fs";
const extra = readFileSync(new URL("./mini.js", import.meta.url), "utf8");
// Experimental hooks only. Keep normal web builds and the desktop app untouched.
await build({
  configFile: "vite.web.config.ts",
  build: { outDir: "../../target/pip-poc", emptyOutDir: false },
  plugins: [
    {
      name: "stage-pip-poc",
      enforce: "pre",
      transform(src, id) {
        if (!id.endsWith("/web/media.ts")) return;
        for (const [before, after] of [
          ["node.connect(c.destination)", "node.connect(pipe ?? c.destination)"],
          ["export function reset() {", "export function reset() { stopMini();"],
          ["current = data;", "current = data;panel.hidden=!data.stage;"],
        ]) {
          if (!src.includes(before)) this.error("PiP PoC hook missing: " + before);
          src = src.replace(before, after);
        }
        return src + extra;
      },
    },
  ],
});
