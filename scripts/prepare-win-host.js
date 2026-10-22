// Build the Windows NVENC host and place it where Tauri expects a sidecar.
// macOS/Linux builds skip this step; the Windows-only Tauri config references
// the sidecar, and the app's Host this PC button looks for it next to the app.

import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

if (process.platform !== "win32") {
  process.exit(0);
}

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const targetTriple =
  process.arch === "arm64"
    ? "aarch64-pc-windows-msvc"
    : "x86_64-pc-windows-msvc";
const source = resolve(rootDir, "target", "release", "orchardpane-win-host.exe");
const destination = resolve(
  rootDir,
  "src-tauri",
  "binaries",
  `orchardpane-win-host-${targetTriple}.exe`,
);

const build = spawnSync(
  "cargo",
  ["build", "-p", "orchardpane-windows-host", "--release", "--bin", "orchardpane-win-host"],
  { cwd: rootDir, stdio: "inherit" },
);
if (build.status !== 0) {
  process.exit(build.status ?? 1);
}
if (!existsSync(source)) {
  console.error(`Windows host binary was not produced at ${source}`);
  process.exit(1);
}
mkdirSync(dirname(destination), { recursive: true });
copyFileSync(source, destination);
console.log(`Prepared Windows NVENC sidecar: ${destination}`);
