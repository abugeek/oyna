# Builds the shared Rust OPV2 receiver for Android.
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
    cargo ndk -t x86_64 -t arm64-v8a `
        -o (Join-Path $PSScriptRoot "app\src\main\jniLibs") `
        build -p orchardpane-transport --features android-jni --release
    if ($LASTEXITCODE -ne 0) { throw "cargo ndk failed with $LASTEXITCODE" }
}
finally {
    Pop-Location
}
