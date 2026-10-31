#!/usr/bin/env bash
# Builds the core, generates the Swift bindings and runs the Swift smoke test.
# macOS only. Output goes to target/uniffi-swift; nothing generated is committed.
set -euo pipefail

root="$(cd "$(dirname "$0")/../../.." && pwd)"
out="$root/target/uniffi-swift"
cd "$root"

cargo build -p oyna-core-ffi
mkdir -p "$out"
cargo run -q -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/liboyna_core_ffi.dylib \
  --language swift --out-dir "$out" --no-format

swiftc -o "$out/smoke" \
  "$out/oyna_core_ffi.swift" \
  "crates/core-ffi/tests/swift/main.swift" \
  -Xcc "-fmodule-map-file=$out/oyna_core_ffiFFI.modulemap" \
  -I "$out" -L target/debug -loyna_core_ffi

DYLD_LIBRARY_PATH=target/debug "$out/smoke"
