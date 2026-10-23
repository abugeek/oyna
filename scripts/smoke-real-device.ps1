# Real Android device smoke test for a running OrchardPane host.
#
# This does not claim latency correctness. It proves the physical handshake,
# UDP punch/receiver startup, codec negotiation, and a live decode path. Pair
# it with scripts/latency-flash.ps1 plus scripts/measure-latency.py for the
# objective glass-to-glass and A/V check.
#
# Example:
#   .\scripts\smoke-real-device.ps1 -HostAddress 192.168.1.5 -AndroidSerial TFY-LX1
#   .\scripts\smoke-real-device.ps1 -HostAddress 192.168.1.5 -Apk android-client\app\build\outputs\apk\debug\app-debug.apk -Pairing "<code>"
param(
    [Parameter(Mandatory = $true)]
    [string]$HostAddress,
    [int]$Port = 5901,
    [string]$AndroidSerial = "",
    [string]$Apk = "",
    [string]$Pairing = "",
    [int]$DurationSeconds = 20,
    [switch]$ForceTcp,
    [switch]$NoInstall
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$logDir = Join-Path $repo ".tmp\smoke-android-$stamp"
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$logcatPath = Join-Path $logDir "logcat.txt"
$summaryPath = Join-Path $logDir "summary.txt"

function Invoke-Adb {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Arguments)
    $prefix = @()
    if ($AndroidSerial) { $prefix = @("-s", $AndroidSerial) }
    & adb @prefix @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "adb $($Arguments -join ' ') failed with exit code $LASTEXITCODE"
    }
}

Write-Host "== OrchardPane real-device smoke: $HostAddress`:$Port =="
$client = [System.Net.Sockets.TcpClient]::new()
try {
    $connect = $client.BeginConnect($HostAddress, $Port, $null, $null)
    if (-not $connect.AsyncWaitHandle.WaitOne(3000)) {
        throw "TCP $HostAddress`:$Port did not accept a connection within 3 s"
    }
    $client.EndConnect($connect)
} finally {
    $client.Dispose()
}
Write-Host "TCP listener reachable."

$devices = & adb devices
if ($LASTEXITCODE -ne 0) { throw "adb is not available on PATH" }
if ($AndroidSerial) {
    if ($devices -notmatch [regex]::Escape($AndroidSerial)) {
        throw "device $AndroidSerial is not listed by adb devices"
    }
} else {
    $authorized = ($devices | Select-String -Pattern "`tdevice$").Count
    if ($authorized -ne 1) {
        throw "expected exactly one authorized adb device; pass -AndroidSerial (found $authorized)"
    }
}

if ($Apk -and -not $NoInstall) {
    if (-not (Test-Path $Apk)) { throw "APK not found: $Apk" }
    Write-Host "Installing $Apk ..."
    Invoke-Adb install -r $Apk | Out-Host
}

Invoke-Adb logcat -c | Out-Null
$intent = @(
    "shell", "am", "start", "-n", "dev.orchardpane.mobile/.MainActivity",
    "--es", "host", $HostAddress,
    "--ei", "port", "$Port"
)
if (-not $ForceTcp) { $intent += @("--ez", "udp", "true") } else { $intent += @("--ez", "udp", "false") }
if ($Pairing) { $intent += @("--es", "pairing", $Pairing) }
Invoke-Adb @intent | Out-Host

Write-Host "Capturing logcat for $DurationSeconds s ..."
Start-Sleep -Seconds $DurationSeconds
$adbPrefix = @()
if ($AndroidSerial) { $adbPrefix = @("-s", $AndroidSerial) }
$log = & adb @adbPrefix logcat -d -v time
$log | Set-Content -Path $logcatPath -Encoding utf8

$checks = [ordered]@{
    "handshake ACK"       = "ack kind=2"
    "UDP receiver"        = "OPV2 UDP listening"
    "codec configured"    = "MediaCodec|configured|decoder"
    "decoded frames"      = "decoded|frames=|fps"
    "UDP fallback warning" = "no UDP datagrams|reconnecting over TCP|UDP stalled"
}
$failed = @()
$lines = @()
foreach ($entry in $checks.GetEnumerator()) {
    $matched = [bool]($log | Select-String -Pattern $entry.Value -Quiet)
    if ($entry.Key -eq "UDP fallback warning") {
        # A fallback is a failure unless this run explicitly requested TCP.
        $lines += "{0,-22} {1}" -f $entry.Key, $(if ($matched) { "SEEN" } else { "none" })
        if ($matched -and -not $ForceTcp) { $failed += $entry.Key }
        continue
    }
    $lines += "{0,-22} {1}" -f $entry.Key, $(if ($matched) { "PASS" } else { "MISS" })
    if (-not $matched -and $entry.Key -in @("handshake ACK", "UDP receiver", "codec configured", "decoded frames")) {
        $failed += $entry.Key
    }
}

$udpPunch = [bool]($log | Select-String -Pattern "OPV2 UDP punch" -Quiet)
$lines += "{0,-22} {1}" -f "UDP punch evidence", $(if ($udpPunch) { "PASS" } else { "MISS (may be unnecessary on this AP)" })

$lines += ""
$lines += "Log: $logcatPath"
$lines | Tee-Object -FilePath $summaryPath
Write-Host "Summary: $summaryPath"

if ($failed.Count -gt 0) {
    throw "real-device smoke failed checks: $($failed -join ', ')"
}
Write-Host "Real-device smoke passed."
