#!/usr/bin/env bash
# Builds the Android native libraries and the Kotlin UniFFI binding.
#
# The generated jniLibs/ and uniffi/ trees are not committed, so a clean
# checkout has no .so files and no `uniffi.oyna_core_ffi` package — the app then
# fails to compile. Running this first is what makes `./gradlew assembleDebug`
# reproducible.
set -euo pipefail
cd "$(dirname "$0")/.."

: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME to an NDK under \$ANDROID_HOME/ndk}"
export PATH="$HOME/.cargo/bin:$PATH"

if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

command -v cargo-ndk >/dev/null 2>&1 || {
  echo "cargo-ndk not found: cargo install cargo-ndk --locked" >&2
  exit 1
}

# arm64 for devices, x86_64 so the emulator on an Apple Silicon Mac works.
TARGETS=(-t arm64-v8a -t x86_64)
OUT=android-client/app/src/main/jniLibs

cargo ndk "${TARGETS[@]}" -o "$OUT" build -p oyna-transport --features android-jni --release
cargo ndk "${TARGETS[@]}" -o "$OUT" build -p oyna-core-ffi --release

# The Kotlin binding is generated from the host dylib's metadata; the native
# libraries above are what it loads at run time.
cargo build -p oyna-core-ffi
cargo run -q -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/liboyna_core_ffi.dylib \
  --language kotlin --no-format \
  --out-dir android-client/app/src/main/java

echo
echo "native libraries:"
find "$OUT" -name '*.so' -print | sed 's/^/  /'
echo "kotlin binding:  android-client/app/src/main/java/uniffi/oyna_core_ffi/oyna_core_ffi.kt"
