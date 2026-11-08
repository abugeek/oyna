#!/usr/bin/env bash
# Builds the shared Rust libraries and Kotlin bindings for Android.
# Requires Rust, Android NDK 28, and `cargo install cargo-ndk --locked`.
#
# This is the macOS/Linux twin of build-native.ps1; keep the two in step.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(dirname "$here")"

if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
    if [[ ! -d "$sdk/ndk" ]]; then
        echo "No Android NDK found under $sdk/ndk" >&2
        exit 1
    fi
    # Newest NDK by name, matching the PowerShell script's sort.
    ANDROID_NDK_HOME="$sdk/ndk/$(ls "$sdk/ndk" | sort -V | tail -n 1)"
    export ANDROID_NDK_HOME
fi

jni="$here/app/src/main/jniLibs"
java="$here/app/src/main/java"
targets=(-t x86_64 -t arm64-v8a)

cd "$repo"

# One invocation, not three. `cargo ndk -o` copies every library it built, so a
# later invocation without `android-jni` rebuilds oyna-transport without the
# feature and overwrites the good .so with one that has no JNI exports — the app
# then dies on session start with UnsatisfiedLinkError on StreamPolicy.nativeNew.
cargo ndk "${targets[@]}" -o "$jni" build \
    -p oyna-transport -p oyna-core-ffi -p oyna-viewer-ffi \
    --features oyna-transport/android-jni --release

# UniFFI generates the Kotlin bridge for the host build machine, then the
# Android build compiles it against the .so files above.
host_lib() {
    case "$(uname -s)" in
        Darwin) echo "target/debug/lib$1.dylib" ;;
        MINGW* | MSYS* | CYGWIN*) echo "target/debug/$1.dll" ;;
        *) echo "target/debug/lib$1.so" ;;
    esac
}

cargo build -p oyna-core-ffi
cargo run -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library "$(host_lib oyna_core_ffi)" --language kotlin --out-dir "$java"

cargo build -p oyna-viewer-ffi
cargo run -p oyna-viewer-ffi --features bindgen --bin uniffi-bindgen -- \
    generate --library "$(host_lib oyna_viewer_ffi)" --language kotlin --out-dir "$java"
