# Two-session WGC restart smoke test.
#
# Starts the Windows host with ORCHARD_WGC_CAPTURE=1, performs two independent
# OPV1/TCP handshakes, and requires an ACK plus at least one encoded video
# packet in each session. The parent must log two restartable WGC workers and no
# worker-pipe failure. This is the regression check for the old one-shot WGC
# behaviour.
#
# Example:
#   .\scripts\smoke-wgc-restart.ps1
#   .\scripts\smoke-wgc-restart.ps1 -HostExe target\release\orchardpane-win-host.exe
param(
    [string]$HostExe = "target\debug\orchardpane-win-host.exe",
    [int]$Port = 15901,
    [int]$Fps = 30,
    [int]$BitrateKbps = 6000
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$hostPath = Join-Path $repo $HostExe
if (-not (Test-Path $hostPath)) {
    throw "host binary not found: $hostPath (build orchardpane-windows-host first)"
}
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$logDir = Join-Path $repo ".tmp\smoke-wgc-$stamp"
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$stdoutPath = Join-Path $logDir "host.stdout.log"
$stderrPath = Join-Path $logDir "host.stderr.log"

$env:ORCHARD_WGC_CAPTURE = "1"
$process = Start-Process -FilePath $hostPath `
    -ArgumentList @("--port", "$Port", "--fps", "$Fps", "--bitrate", "$BitrateKbps") `
    -PassThru -RedirectStandardOutput $stdoutPath -RedirectStandardError $stderrPath
Start-Sleep -Seconds 2

$python = @"
import socket, struct, sys, time
port = int(sys.argv[1])
for attempt in (1, 2):
    payload = struct.pack('>HBBHHHIB', 1, 1, 0, 1280, 720, 30, 6000, 72)
    header = b'OPV1' + bytes([1, 0]) + struct.pack('>HII', 0, 0, len(payload))
    with socket.create_connection(('127.0.0.1', port), timeout=10) as sock:
        sock.sendall(header + payload)
        sock.settimeout(0.5)
        got_ack = False
        videos = 0
        deadline = time.time() + 5.0
        while time.time() < deadline:
            data = b''
            try:
                while len(data) < 16:
                    chunk = sock.recv(16 - len(data))
                    if not chunk:
                        raise SystemExit(f'session {attempt}: connection closed before ACK/video')
                    data += chunk
                length = struct.unpack('>I', data[12:16])[0]
                body = b''
                while len(body) < length:
                    chunk = sock.recv(length - len(body))
                    if not chunk:
                        raise SystemExit(f'session {attempt}: connection closed while reading packet body')
                    body += chunk
            except socket.timeout:
                continue
            if data[4] == 2:
                got_ack = True
            elif data[4] == 3:
                videos += 1
                if got_ack and videos > 0:
                    break
        print(f'session {attempt}: ack={got_ack} video={videos}')
        if not got_ack or videos == 0:
            raise SystemExit(f'session {attempt}: expected ACK and at least one video packet')
    time.sleep(1)
"@

try {
    $python | python - $Port
    if ($LASTEXITCODE -ne 0) {
        throw "two-session WGC probe failed with exit code $LASTEXITCODE"
    }
} finally {
    Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
}

$log = Get-Content $stdoutPath -Raw
$workers = ([regex]::Matches($log, "using Windows Graphics Capture in a restartable worker process")).Count
$pipeFailures = ([regex]::Matches($log, "WGC worker pipe failed")).Count
Write-Host "WGC workers started: $workers"
Write-Host "Worker pipe failures: $pipeFailures"
Write-Host "Logs: $stdoutPath"
if ($workers -lt 2) {
    throw "expected two WGC worker starts, saw $workers"
}
if ($pipeFailures -gt 0) {
    throw "WGC worker channel failed $pipeFailures time(s)"
}
if ((Get-Content $stderrPath -Raw) -match "panicked|thread '.*' panicked") {
    throw "the host stderr contains a panic"
}
Write-Host "WGC two-session restart smoke passed."
