// Build the platform's stream host and place it where Tauri expects a sidecar.
// Windows builds the NVENC host; macOS builds the Swift host (build.sh, signed
// with ORCHARD_CODESIGN_IDENTITY if set). Other platforms skip this step.

import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function prepareMac() {
  const triple = process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin";
  const build = spawnSync("bash", [resolve(rootDir, "macos-host", "build.sh")], {
    cwd: rootDir,
    stdio: "inherit",
  });
  if (build.status !== 0) {
    process.exit(build.status ?? 1);
  }
  const source = resolve(rootDir, "macos-host", ".build", "release", "orchardpane-host");
  if (!existsSync(source)) {
    console.error(`macOS host binary was not produced at ${source}`);
    process.exit(1);
  }
  const destination = resolve(rootDir, "src-tauri", "binaries", `orchardpane-host-${triple}`);
  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination);
  console.log(`Prepared macOS host sidecar: ${destination}`);
}

if (process.platform === "darwin") {
  prepareMac();
  process.exit(0);
}
if (process.platform !== "win32") {
  process.exit(0);
}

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
