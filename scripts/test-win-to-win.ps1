<#
.SYNOPSIS
Launches two isolated Windows Oyna instances on this PC for Windows-to-Windows testing.

.DESCRIPTION
Starts a "host" instance and a "viewer" instance with separate device identities,
data directories (%LOCALAPPDATA%\OynaData\instance-host and instance-viewer),
separate TCP ports (default 5911 and 5912), and localhost discovery enabled so
neither instance touches your main Oyna profile on port 5901.

.PARAMETER Configuration
WinUI build configuration to launch (Release or Debug). Defaults to Release if present.

.PARAMETER HostPort
TCP port for the host test instance (default 5911).

.PARAMETER ViewerPort
TCP port for the viewer test instance (default 5912).

.PARAMETER Clean
Deletes %LOCALAPPDATA%\OynaData\instance-host and instance-viewer before launching
so you can test fresh onboarding and first-time pairing from scratch.
#>
[CmdletBinding()]
param(
    [ValidateSet("Auto", "Release", "Debug")]
    [string]$Configuration = "Auto",
    [ValidateRange(1024, 65535)]
    [int]$HostPort = 5911,
    [ValidateRange(1024, 65535)]
    [int]$ViewerPort = 5912,
    [switch]$Clean
)

$ErrorActionPreference = "Stop"

if ($HostPort -eq $ViewerPort) {
    throw "HostPort and ViewerPort must be different."
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$releaseExe = Join-Path $repoRoot "windows-app\Oyna.WinUI\bin\x64\Release\net8.0-windows10.0.19041.0\Oyna.exe"
$debugExe = Join-Path $repoRoot "windows-app\Oyna.WinUI\bin\x64\Debug\net8.0-windows10.0.19041.0\Oyna.exe"

$exePath = switch ($Configuration) {
    "Release" { $releaseExe }
    "Debug" { $debugExe }
    default {
        if (Test-Path $releaseExe) { $releaseExe } else { $debugExe }
    }
}

if (-not (Test-Path $exePath)) {
    throw "Oyna.exe not found at $exePath. Build it first with: dotnet build windows-app/Oyna.WinUI.sln -c Release -p:Platform=x64"
}

$exeDir = Split-Path -Parent $exePath
$ffiDll = Join-Path $exeDir "oyna_win_ffi.dll"
if (-not (Test-Path $ffiDll)) {
    throw "oyna_win_ffi.dll not found beside $exePath. Build it with: cargo build --release -p oyna-win-ffi"
}

$baseData = Join-Path $env:LOCALAPPDATA "OynaData"
$hostData = Join-Path $baseData "instance-host"
$viewerData = Join-Path $baseData "instance-viewer"

if ($Clean) {
    foreach ($dir in @($hostData, $viewerData)) {
        if (Test-Path $dir) {
            Remove-Item $dir -Recurse -Force
            Write-Host "Cleaned $dir"
        }
    }
}

Write-Host "Launching isolated Windows-to-Windows Oyna instances from:" -ForegroundColor Cyan
Write-Host "  $exePath"
Write-Host ""

Start-Process -FilePath $exePath -WorkingDirectory $exeDir -ArgumentList @(
    "--instance", "host",
    "--port", "$HostPort",
    "--allow-localhost"
)

Start-Sleep -Milliseconds 600

Start-Process -FilePath $exePath -WorkingDirectory $exeDir -ArgumentList @(
    "--instance", "viewer",
    "--port", "$ViewerPort",
    "--allow-localhost"
)

Write-Host "Started:" -ForegroundColor Green
Write-Host "  Host instance   : Oyna (... (host))   port $HostPort  data: $hostData"
Write-Host "  Viewer instance : Oyna (... (viewer)) port $ViewerPort  data: $viewerData"
Write-Host ""
Write-Host "Quick test tips on one PC:" -ForegroundColor Yellow
Write-Host "  1. Finish quick setup in both windows, then turn ON Screen Share in the (host) window."
Write-Host "  2. In the (viewer) window, your (host) instance will appear under Nearby automatically."
Write-Host "  3. Pair them once (6-digit code / My Devices / Saved / Just This Once)."
Write-Host "  4. To avoid audio feedback on one PC, set Audio output to Host (or use headphones)."
Write-Host "  5. Re-run with -Clean anytime to wipe both test profiles without touching your main Oyna data."
