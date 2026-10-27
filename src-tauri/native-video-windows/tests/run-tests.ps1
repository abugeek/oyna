# Build and run the Windows native video helper tests with MSVC.
#
# Usage (from anywhere):
#   pwsh -File src-tauri/native-video-windows/tests/run-tests.ps1
#   pwsh -File src-tauri/native-video-windows/tests/run-tests.ps1 -NoSanitizer
#
# The default build uses AddressSanitizer (/fsanitize=address) and the same
# warnings-as-errors flags as src-tauri/build.rs. Build output goes to
# %TEMP%\orchard-native-video-tests so nothing lands in the repository.

param(
    [switch]$NoSanitizer
)

$ErrorActionPreference = "Stop"

$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) {
    throw "vswhere.exe not found; install Visual Studio with the C++ workload"
}
$vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vsPath) {
    throw "no Visual Studio C++ toolchain found"
}
$vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
if (-not (Test-Path $vcvars)) {
    throw "vcvars64.bat not found at $vcvars"
}

$outDir = Join-Path $env:TEMP "orchard-native-video-tests"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$source = Join-Path $PSScriptRoot "native_video_windows_test.cpp"

$flags = "/nologo /std:c++20 /W4 /WX /permissive- /EHsc /Zi"
if (-not $NoSanitizer) {
    $flags += " /fsanitize=address"
}
$command = "`"$vcvars`" >nul && cd /d `"$outDir`" && cl $flags `"$source`" /Fe:native_video_windows_test.exe && native_video_windows_test.exe"
cmd /c $command
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
exit 0
