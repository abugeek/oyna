// Build the platform's stream host and place it where Tauri expects a sidecar.
// Windows builds the NVENC host; macOS builds the Swift host (build.sh, signed
// with ORCHARD_CODESIGN_IDENTITY if set). Other platforms skip this step.
//
// Pass --stub to produce a placeholder sidecar file without compiling the host.
// This allows cargo clippy / cargo check on the workspace to succeed locally
// and in CI without running a full host build.

import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const isStub = process.argv.includes("--stub") || Boolean(process.env.ORCHARD_STUB_SIDECAR);

const targetDir = process.env.CARGO_TARGET_DIR
  ? resolve(rootDir, process.env.CARGO_TARGET_DIR)
  : resolve(rootDir, "target");

function prepareMac() {
  const triple =
    process.env.CARGO_BUILD_TARGET ||
    (process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin");
  const destination = resolve(rootDir, "src-tauri", "binaries", `orchardpane-host-${triple}`);

  if (isStub) {
    mkdirSync(dirname(destination), { recursive: true });
    if (!existsSync(destination)) {
      writeFileSync(destination, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
      console.log(`Created stub macOS host sidecar: ${destination}`);
    } else {
      console.log(`macOS host sidecar already exists at ${destination}`);
    }
    return;
  }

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
  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination);
  console.log(`Prepared macOS host sidecar: ${destination}`);
}

function prepareWindows() {
  const targetTriple =
    process.env.CARGO_BUILD_TARGET ||
    (process.arch === "arm64" ? "aarch64-pc-windows-msvc" : "x86_64-pc-windows-msvc");
  const destination = resolve(
    rootDir,
    "src-tauri",
    "binaries",
    `orchardpane-win-host-${targetTriple}.exe`,
  );

  if (isStub) {
    mkdirSync(dirname(destination), { recursive: true });
    if (!existsSync(destination)) {
      // Minimal dummy content so tauri-build finds the externalBin sidecar
      writeFileSync(destination, "MZstub", { mode: 0o755 });
      console.log(`Created stub Windows NVENC sidecar: ${destination}`);
    } else {
      console.log(`Windows NVENC sidecar already exists at ${destination}`);
    }
    return;
  }

  const cargoArgs = [
    "build",
    "-p",
    "orchardpane-windows-host",
    "--release",
    "--bin",
    "orchardpane-win-host",
  ];
  if (process.env.CARGO_BUILD_TARGET) {
    cargoArgs.push("--target", process.env.CARGO_BUILD_TARGET);
  }

  const build = spawnSync("cargo", cargoArgs, { cwd: rootDir, stdio: "inherit" });
  if (build.status !== 0) {
    process.exit(build.status ?? 1);
  }

  // Look for the binary in target triple subdir first if specified, else root target dir
  const candidatePaths = [
    resolve(targetDir, targetTriple, "release", "orchardpane-win-host.exe"),
    resolve(targetDir, "release", "orchardpane-win-host.exe"),
  ];

  const source = candidatePaths.find((p) => existsSync(p));
  if (!source) {
    console.error(
      `Windows host binary was not produced. Looked at:\n  - ${candidatePaths.join("\n  - ")}\n(CARGO_TARGET_DIR=${targetDir}, CARGO_BUILD_TARGET=${process.env.CARGO_BUILD_TARGET ?? "unset"})`,
    );
    process.exit(1);
  }

  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination);
  console.log(`Prepared Windows NVENC sidecar: ${destination}`);
}

if (process.platform === "darwin") {
  prepareMac();
  process.exit(0);
}

if (process.platform === "win32") {
  prepareWindows();
  process.exit(0);
}

if (isStub) {
  prepareWindows();
  prepareMac();
}
