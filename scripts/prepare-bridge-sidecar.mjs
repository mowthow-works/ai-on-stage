import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const repoRoot = path.resolve(__dirname, "..");

function detectHostTargetTriple() {
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const match = out.match(/^host:\s*(\S+)/m);
  if (!match) {
    throw new Error("rustc -vV から host ターゲットトリプルを取得できませんでした");
  }
  return match[1].trim();
}

function main() {
  const triple = detectHostTargetTriple();
  const isWin = triple.includes("windows");
  const ext = isWin ? ".exe" : "";

  console.log(`[sidecar] Building ai-on-stage-bridge (release) for ${triple}...`);
  execFileSync(
    "cargo",
    ["build", "--release", "-p", "stage-mcp", "--bin", "ai-on-stage-bridge"],
    { cwd: repoRoot, stdio: "inherit" },
  );

  const builtPath = path.join(repoRoot, "target", "release", `ai-on-stage-bridge${ext}`);
  if (!existsSync(builtPath)) {
    throw new Error(`ビルド済みバイナリが見つかりません: ${builtPath}`);
  }

  const binariesDir = path.join(repoRoot, "src-tauri", "binaries");
  mkdirSync(binariesDir, { recursive: true });
  const destPath = path.join(binariesDir, `ai-on-stage-bridge-${triple}${ext}`);
  copyFileSync(builtPath, destPath);

  const sizeKb = (statSync(destPath).size / 1024).toFixed(1);
  console.log(`[sidecar] Ready: ${path.relative(repoRoot, destPath)} (${sizeKb} KB)`);
}

main();
