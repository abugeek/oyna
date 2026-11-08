# Builds the shared Rust libraries and Kotlin bindings for Android.
# Requires Rust, Android NDK 28, and `cargo install cargo-ndk --locked`.
$ErrorActionPreference = "Stop"

if (-not $env:ANDROID_NDK_HOME) {
    $sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else {
        Join-Path $env:LOCALAPPDATA "Android\Sdk"
    }
    $ndk = Get-ChildItem (Join-Path $sdk "ndk") -Directory -ErrorAction Stop |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if (-not $ndk) { throw "No Android NDK found under $sdk\ndk" }
    $env:ANDROID_NDK_HOME = $ndk.FullName
}

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    $jni = Join-Path $PSScriptRoot "app\src\main\jniLibs"
    # One invocation, not three. `cargo ndk -o` copies every library it built,
    # so a later invocation without `android-jni` rebuilds oyna-transport
    # without the feature and overwrites the good .so with one that has no JNI
    # exports — the app then dies on session start with UnsatisfiedLinkError on
    # StreamPolicy.nativeNew.
    cargo ndk -t x86_64 -t arm64-v8a -o $jni `
        build -p oyna-transport -p oyna-core-ffi -p oyna-viewer-ffi `
        --features oyna-transport/android-jni --release
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk failed with $LASTEXITCODE" }

    # UniFFI generates the Kotlin bridge for the host build machine, then the
    # Android build compiles it against the .so files above.
    cargo build -p oyna-core-ffi
    if ($LASTEXITCODE -ne 0) { throw "cargo build (core-ffi) failed with $LASTEXITCODE" }
    cargo run -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- `
        generate --library (Join-Path $repo "target\debug\oyna_core_ffi.dll") `
        --language kotlin --out-dir (Join-Path $PSScriptRoot "app\src\main\java")
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen (core-ffi) failed with $LASTEXITCODE" }

    cargo build -p oyna-viewer-ffi
    if ($LASTEXITCODE -ne 0) { throw "cargo build (viewer-ffi) failed with $LASTEXITCODE" }
    cargo run -p oyna-viewer-ffi --features bindgen --bin uniffi-bindgen -- `
        generate --library (Join-Path $repo "target\debug\oyna_viewer_ffi.dll") `
        --language kotlin --out-dir (Join-Path $PSScriptRoot "app\src\main\java")
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen (viewer-ffi) failed with $LASTEXITCODE" }
}
finally {
    Pop-Location
}
