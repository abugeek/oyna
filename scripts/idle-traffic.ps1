# Idle-traffic measurement for 07-M0: how many bytes does an idle session cost?
#
# Run this on the WINDOWS HOST, elevated, while a viewer is connected and the
# desktop is still. The script drives the phases itself:
#
#   0 .. MotionSeconds          "motion": scroll or drag something on the captured
#                               desktop. Not reported as idle, but its bytes are
#                               printed for context.
#   .. + SettleSeconds          the first seconds of stillness. Thrown away, because
#                               a still screen still settles (refinement, last
#                               key frame, audio tail).
#   .. Seconds                  the measured window (default 50 s = 60 - 10).
#
#   .\scripts\idle-traffic.ps1 -Seconds 60 -MotionSeconds 5 -Audio On
#
# Traffic is counted per packet with pktmon, filtered to the session's TCP and
# UDP ports, so nothing else on the machine leaks into the number. pktmon's text
# dump has no packet length column that survives across Windows builds, so the
# ETL is converted with `pktmon etl2pcap` and the pcapng block lengths are summed
# instead: the block's original length is the on-the-wire frame size and its
# timestamp places the packet in the window. If pktmon cannot be used at all,
# the script falls back to adapter byte counters and says so loudly, because
# those include every other flow on the adapter.
#
# Audio is negotiated by the viewer's hello, not by a host flag: -Audio only
# labels the run and is written to the CSV, so "audio on" and "audio off"
# baselines can be told apart. Baselines belong in
# docs/verification/data/phase-1/baseline/.

[CmdletBinding()]
param(
    [int]$Seconds = 60,
    [int]$MotionSeconds = 5,
    [int]$TcpPort = 5901,
    [int[]]$UdpPorts = @(5901, 5902),
    [ValidateSet("On", "Off")]
    [string]$Audio = "On",
    [string]$Out = "",
    # Seconds of stillness discarded before the measured window. The default 10
    # is what the plan means by "kbps over the last 50 s" for -Seconds 60.
    [int]$SettleSeconds = 10,
    [string]$Component = "nics",
    # Force the adapter-counter path, for a cross-check run.
    [switch]$PerfCounters,
    [switch]$KeepEtl
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$CSV_HEADER = "utc_start,utc_end,motion_seconds,seconds,settle_seconds,window_s,tcp_port,udp_ports,audio,source,packets,duplicate_snapshots,bytes_total,bytes_tcp,bytes_udp,bytes_other,motion_bytes,idle_kbps"
$INVARIANT = [System.Globalization.CultureInfo]::InvariantCulture

function Format-Number {
    param([double]$Value, [string]$Format = "F1")
    return $Value.ToString($Format, $INVARIANT)
}

function Assert-Preconditions {
    if ($PSVersionTable.PSVersion.Major -lt 7) {
        throw "PowerShell 7 or newer is required (found $($PSVersionTable.PSVersion)). Run: pwsh -File scripts\idle-traffic.ps1"
    }
    if (-not $IsWindows) {
        throw "This script measures a Windows host with pktmon and only runs on Windows."
    }
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [System.Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "Administrator rights are required: pktmon needs them to load its driver and set filters. Start an elevated PowerShell 7 and run the script again."
    }
    if ($Seconds -le 0) {
        throw "-Seconds must be positive (got $Seconds)."
    }
    if ($MotionSeconds -lt 0) {
        throw "-MotionSeconds must be zero or more (got $MotionSeconds)."
    }
    if ($SettleSeconds -lt 0) {
        throw "-SettleSeconds must be zero or more (got $SettleSeconds)."
    }
    if ($Seconds - $SettleSeconds -le 0) {
        throw "-Seconds ($Seconds) must be larger than -SettleSeconds ($SettleSeconds) or the measured window is empty."
    }
    if ($TcpPort -le 0 -or $TcpPort -gt 65535) {
        throw "-TcpPort must be a port number (got $TcpPort)."
    }
    foreach ($port in $UdpPorts) {
        if ($port -le 0 -or $port -gt 65535) {
            throw "-UdpPorts must be port numbers (got $port)."
        }
    }
}

function Wait-WithCountdown {
    param([int]$SecondsToWait, [string]$Label)
    for ($remaining = $SecondsToWait; $remaining -gt 0; $remaining--) {
        Write-Host ("  {0}: {1,3}s" -f $Label, $remaining)
        Start-Sleep -Seconds 1
    }
}

function Invoke-Pktmon {
    param([string[]]$PktmonArgs)
    $output = & pktmon @PktmonArgs 2>&1 | ForEach-Object { "$_" }
    return [pscustomobject]@{ Code = $LASTEXITCODE; Output = @($output) }
}

function Reset-PktmonFilters {
    # The filter list is global and survives between captures; stale filters from
    # an earlier run would silently change what this run counts.
    $result = Invoke-Pktmon @("filter", "remove")
    if ($result.Code -ne 0) {
        Write-Warning ("pktmon filter remove returned {0}: {1}" -f $result.Code, ($result.Output -join " "))
    }
}

function Set-PktmonFilters {
    Reset-PktmonFilters
    $result = Invoke-Pktmon @("filter", "add", "-p", "$TcpPort", "-t", "tcp")
    if ($result.Code -ne 0) {
        throw ("pktmon filter add failed for TCP {0}: {1}" -f $TcpPort, ($result.Output -join " "))
    }
    $udpFilter = @("filter", "add", "-p") + @($UdpPorts | ForEach-Object { "$_" }) + @("-t", "udp")
    $result = Invoke-Pktmon $udpFilter
    if ($result.Code -ne 0) {
        throw ("pktmon filter add failed for UDP {0}: {1}" -f ($UdpPorts -join ","), ($result.Output -join " "))
    }
    $list = Invoke-Pktmon @("filter", "list")
    if ($list.Code -eq 0) {
        Write-Host "pktmon filters:"
        $list.Output | ForEach-Object { Write-Host "  $_" }
    }
}

function Read-PcapngPackets {
    <#
      Return one object per enhanced packet block: absolute UTC time, original
      length, transport protocol and ports.

      pktmon writes pcapng little endian with microsecond interface resolution.
      Only the blocks this script needs are decoded; every other block is skipped
      by its own length, so an unknown block type cannot break the parse.
    #>
    param([string]$Path)

    $packets = [System.Collections.Generic.List[object]]::new()
    $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read)
    $reader = [System.IO.BinaryReader]::new($stream)
    try {
        $resolution = 1e-6
        $sawSectionHeader = $false
        while ($stream.Position + 12 -le $stream.Length) {
            $typeBytes = $reader.ReadBytes(4)
            if ($typeBytes.Length -lt 4) { break }
            $blockType = [System.BitConverter]::ToUInt32($typeBytes, 0)
            $lengthBytes = $reader.ReadBytes(4)
            if ($lengthBytes.Length -lt 4) { break }
            $blockLength = [System.BitConverter]::ToUInt32($lengthBytes, 0)
            if ($blockLength -lt 12 -or ($blockLength % 4) -ne 0 -or $blockLength -gt 67108864) {
                throw ("pcapng block type 0x{0:X8} has an impossible length {1} at offset {2}" -f $blockType, $blockLength, ($stream.Position - 8))
            }
            $body = $reader.ReadBytes([int]$blockLength - 12)
            if ($body.Length -lt [int]$blockLength - 12) {
                throw "pcapng file is truncated"
            }
            $stream.Position = $stream.Position + 4

            if ($blockType -eq 0x0A0D0D0A) {
                # Section header: the byte-order magic decides the endianness of
                # every following block. pktmon always writes little endian, so
                # refuse anything else rather than misread the lengths.
                if ($body.Length -lt 4) { throw "pcapng section header is too short" }
                $magic = [System.BitConverter]::ToUInt32($body, 0)
                if ($magic -ne 0x1A2B3C4D) {
                    throw ("unsupported pcapng byte order (magic 0x{0:X8}); convert the capture with Wireshark first" -f $magic)
                }
                $sawSectionHeader = $true
            }
            elseif ($blockType -eq 0x00000001) {
                # Interface description block: options start after
                # linktype (2) + reserved (2) + snaplen (4).
                $offset = 8
                while ($offset + 4 -le $body.Length) {
                    $optionCode = [System.BitConverter]::ToUInt16($body, $offset)
                    $optionLength = [System.BitConverter]::ToUInt16($body, $offset + 2)
                    if ($optionCode -eq 0) { break }
                    if ($offset + 4 + $optionLength -gt $body.Length) { break }
                    if ($optionCode -eq 9 -and $optionLength -ge 1) {
                        # if_tsresol: high bit means 2^-n, otherwise 10^-n.
                        $value = [int]$body[$offset + 4]
                        if (($value -band 0x80) -ne 0) {
                            $resolution = [math]::Pow(2.0, -1.0 * ($value -band 0x7F))
                        }
                        else {
                            $resolution = [math]::Pow(10.0, -1.0 * $value)
                        }
                    }
                    $offset += 4 + $optionLength + ((4 - ($optionLength % 4)) % 4)
                }
            }
            elseif ($blockType -eq 0x00000006) {
                if (-not $sawSectionHeader) { throw "pcapng packet block before the section header" }
                if ($body.Length -lt 20) { continue }
                $timestampHigh = [System.BitConverter]::ToUInt32($body, 4)
                $timestampLow = [System.BitConverter]::ToUInt32($body, 8)
                $capturedLength = [System.BitConverter]::ToUInt32($body, 12)
                $originalLength = [System.BitConverter]::ToUInt32($body, 16)
                $ticks = ([uint64]$timestampHigh -shl 32) -bor [uint64]$timestampLow
                $secondsSinceEpoch = [double]$ticks * $resolution

                $protocol = "other"
                $sourcePort = 0
                $destinationPort = 0
                if ($capturedLength -ge 34 -and $body.Length -ge 54) {
                    $frame = 20
                    $etherType = ([int]$body[$frame + 12] -shl 8) -bor [int]$body[$frame + 13]
                    $ip = $frame + 14
                    if ($etherType -eq 0x8100 -and $body.Length -ge $ip + 4 + 34) {
                        # 802.1Q tag: the real ethertype sits four bytes later.
                        $etherType = ([int]$body[$ip + 2] -shl 8) -bor [int]$body[$ip + 3]
                        $ip += 4
                    }
                    if ($etherType -eq 0x0800) {
                        $headerLength = ([int]$body[$ip] -band 0x0F) * 4
                        $protocolNumber = [int]$body[$ip + 9]
                        if ($headerLength -ge 20) {
                            if ($protocolNumber -eq 6) { $protocol = "tcp" }
                            elseif ($protocolNumber -eq 17) { $protocol = "udp" }
                            $transport = $ip + $headerLength
                            if ($protocol -ne "other" -and $transport + 4 -le $body.Length) {
                                $sourcePort = ([int]$body[$transport] -shl 8) -bor [int]$body[$transport + 1]
                                $destinationPort = ([int]$body[$transport + 2] -shl 8) -bor [int]$body[$transport + 3]
                            }
                        }
                    }
                    elseif ($etherType -eq 0x86DD -and $body.Length -ge $ip + 40 + 4) {
                        $protocolNumber = [int]$body[$ip + 6]
                        if ($protocolNumber -eq 6) { $protocol = "tcp" }
                        elseif ($protocolNumber -eq 17) { $protocol = "udp" }
                        $transport = $ip + 40
                        if ($protocol -ne "other" -and $transport + 4 -le $body.Length) {
                            $sourcePort = ([int]$body[$transport] -shl 8) -bor [int]$body[$transport + 1]
                            $destinationPort = ([int]$body[$transport + 2] -shl 8) -bor [int]$body[$transport + 3]
                        }
                    }
                }

                # Two component edges can report the same packet twice. The
                # fingerprint (time, length, first bytes) lets the counter notice
                # and refuse to double the byte total.
                $fingerprint = ""
                if ($body.Length -ge 36) {
                    $fingerprint = [System.BitConverter]::ToString($body, 20, 16) + "/" + $originalLength + "/" + $ticks
                }

                $packets.Add([pscustomobject]@{
                        SecondsSinceEpoch = $secondsSinceEpoch
                        Length            = [int64]$originalLength
                        Protocol          = $protocol
                        SourcePort        = $sourcePort
                        DestinationPort   = $destinationPort
                        Fingerprint       = $fingerprint
                    })
            }
        }
        if (-not $sawSectionHeader) {
            throw "not a pcapng file: no section header in $Path"
        }
    }
    finally {
        $reader.Dispose()
        $stream.Dispose()
    }
    return $packets
}

function Get-PortSet {
    $set = [System.Collections.Generic.HashSet[int]]::new()
    [void]$set.Add($TcpPort)
    foreach ($port in $UdpPorts) { [void]$set.Add([int]$port) }
    return $set
}

function Measure-PktmonBytes {
    <#
      One pktmon capture covering motion and stillness, then per-packet
      accounting. Times are relative to the first captured packet: the session
      pings about once a second, so the first packet is within a second of the
      capture start and both the settle and the measured window sit well inside
      the still period. Staying inside pktmon's own clock avoids comparing the
      ETW clock with the wall clock.
    #>
    param([string]$EtlPath, [string]$PcapPath, [string]$TextPath)

    $result = Invoke-Pktmon @(
        "start", "--capture", "--comp", $Component, "--pkt-size", "0",
        "--file-size", "1024", "--file-name", $EtlPath
    )
    if ($result.Code -ne 0) {
        throw ("pktmon start failed: {0}" -f ($result.Output -join " "))
    }
    # Full payloads cost disk but keep the pcapng block's captured and original
    # lengths equal, so the counted length is unambiguously the frame size. The
    # 1 GB circular limit covers a busiest-case 65 s capture.
    Write-Host ("pktmon capturing (component {0}); log {1}" -f $Component, $EtlPath)

    Write-Host ""
    Write-Host ("MOTION now: scroll or drag on the captured desktop for {0} s." -f $MotionSeconds)
    Wait-WithCountdown -SecondsToWait $MotionSeconds -Label "motion"
    Write-Host ("STILL now: stop touching input and leave the desktop alone for {0} s." -f $Seconds)
    Wait-WithCountdown -SecondsToWait $Seconds -Label "still"

    $stop = Invoke-Pktmon @("stop")
    if ($stop.Code -ne 0) {
        Write-Warning ("pktmon stop returned {0}: {1}" -f $stop.Code, ($stop.Output -join " "))
    }
    if (-not (Test-Path -LiteralPath $EtlPath)) {
        throw "pktmon wrote no ETL at $EtlPath; check that the capture actually started"
    }

    $convert = Invoke-Pktmon @("etl2pcap", $EtlPath, "--out", $PcapPath)
    if ($convert.Code -ne 0 -or -not (Test-Path -LiteralPath $PcapPath)) {
        # Keep a text dump anyway: it is what a person reads when the numbers look
        # wrong, even though it cannot be summed.
        $text = Invoke-Pktmon @("etl2txt", $EtlPath, "--out", $TextPath)
        if ($text.Code -ne 0) {
            $text = Invoke-Pktmon @("format", $EtlPath, "-o", $TextPath)
        }
        throw ("pktmon etl2pcap failed, so packet lengths cannot be summed: {0}. A text dump is at {1}; re-run with -PerfCounters for an adapter-level number." -f ($convert.Output -join " "), $TextPath)
    }

    $packets = Read-PcapngPackets -Path $PcapPath
    if ($packets.Count -eq 0) {
        # A different exception type: nothing was captured on the session ports,
        # which is a session or port problem, not a reason to answer the
        # question with adapter-wide counters.
        throw [System.InvalidOperationException]::new(
            ("pktmon captured no packets on ports {0} or {1}. Check the viewer is connected and -TcpPort/-UdpPorts match the session, then run again." -f $TcpPort, ($UdpPorts -join ","))
        )
    }
    return @($packets | Sort-Object -Property SecondsSinceEpoch)
}

function Get-PktmonWindow {
    param($Packets, [int]$Motion, [int]$Settle, [int]$Total)
    $first = $Packets[0].SecondsSinceEpoch
    $windowStart = $Motion + $Settle
    $windowEnd = $Total
    $lastElapsed = $Packets[$Packets.Count - 1].SecondsSinceEpoch - $first
    if ($lastElapsed -lt $windowEnd) {
        # A circular log that wrapped loses the oldest packets, and the window
        # then starts later than intended. Say so instead of silently reporting
        # a shorter window as if it were the agreed one.
        Write-Warning ("capture covers {0} s but the window ends at {1} s; reporting over the shorter window (raise --file-size or reduce other traffic on the machine)" -f (Format-Number $lastElapsed "F1"), $windowEnd)
        $windowEnd = $lastElapsed
    }
    if ($windowEnd -le $windowStart) {
        throw ("captured traffic ends at {0} s, before the measured window starts at {1} s; nothing can be reported" -f (Format-Number $windowEnd "F1"), $windowStart)
    }
    $seen = [System.Collections.Generic.HashSet[string]]::new()
    $portSet = Get-PortSet
    $duplicates = 0
    $counted = 0
    $bytesTotal = [int64]0
    $bytesTcp = [int64]0
    $bytesUdp = [int64]0
    $bytesOther = [int64]0
    $motionBytes = [int64]0
    foreach ($packet in $Packets) {
        $elapsed = $packet.SecondsSinceEpoch - $first
        if ($elapsed -lt 0 -or $elapsed -ge $windowEnd) { continue }
        if (-not ($portSet.Contains($packet.SourcePort) -or $portSet.Contains($packet.DestinationPort))) { continue }
        if ($packet.Fingerprint -ne "" -and -not $seen.Add($packet.Fingerprint)) {
            $duplicates++
            continue
        }
        if ($elapsed -lt $Motion) {
            $motionBytes += $packet.Length
            continue
        }
        if ($elapsed -lt $windowStart) { continue }
        $counted++
        $bytesTotal += $packet.Length
        if ($packet.Protocol -eq "tcp") { $bytesTcp += $packet.Length }
        elseif ($packet.Protocol -eq "udp") { $bytesUdp += $packet.Length }
        else { $bytesOther += $packet.Length }
    }
    return [pscustomobject]@{
        Packets            = $counted
        DuplicateSnapshots = $duplicates
        BytesTotal         = $bytesTotal
        BytesTcp           = $bytesTcp
        BytesUdp           = $bytesUdp
        BytesOther         = $bytesOther
        MotionBytes        = $motionBytes
        WindowSeconds      = [double]($windowEnd - $windowStart)
    }
}

function Get-SessionAdapter {
    # The default route names the adapter that carries the session; falling back
    # to the first up physical adapter keeps the fallback usable on a host with
    # no default route.
    $route = Get-NetRoute -DestinationPrefix "0.0.0.0/0" -ErrorAction SilentlyContinue |
        Sort-Object -Property RouteMetric | Select-Object -First 1
    if ($null -ne $route) {
        $adapter = Get-NetAdapter -InterfaceIndex $route.ifIndex -ErrorAction SilentlyContinue
        if ($null -ne $adapter) { return $adapter }
    }
    return Get-NetAdapter -Physical -ErrorAction SilentlyContinue |
        Where-Object { $_.Status -eq "Up" } | Select-Object -First 1
}

function Measure-AdapterBytes {
    <#
      Fallback: adapter byte counters. They include every flow on the adapter, so
      the result is an upper bound for the session, not the session's own bytes,
      and the window cannot be separated without per-packet timestamps - the
      still-period rate is applied to the whole capture.
    #>
    param([int]$Motion, [int]$Settle, [int]$Total)

    $adapter = Get-SessionAdapter
    if ($null -eq $adapter) {
        throw "no up adapter found for the fallback measurement"
    }
    $sessions = @(Get-NetTCPConnection -LocalPort $TcpPort -ErrorAction SilentlyContinue)
    if ($sessions.Count -eq 0) {
        Write-Warning ("no TCP connection on port {0}; the session is probably UDP or not connected. The adapter counters include all traffic regardless." -f $TcpPort)
    }
    $before = Get-NetAdapterStatistics -Name $adapter.Name
    $startWall = [DateTime]::UtcNow
    Write-Host ""
    Write-Host ("MOTION now: scroll or drag on the captured desktop for {0} s." -f $Motion)
    Wait-WithCountdown -SecondsToWait $Motion -Label "motion"
    Write-Host ("STILL now: leave the desktop alone for {0} s." -f $Total)
    Wait-WithCountdown -SecondsToWait $Total -Label "still"
    $after = Get-NetAdapterStatistics -Name $adapter.Name
    $totalSeconds = ([DateTime]::UtcNow - $startWall).TotalSeconds
    $windowSeconds = [double]($Total - ($Motion + $Settle))
    if ($windowSeconds -le 0) { $windowSeconds = [double]($Total - $Motion) }
    $bytes = [int64]$after.SentBytes - [int64]$before.SentBytes +
        ([int64]$after.ReceivedBytes - [int64]$before.ReceivedBytes)
    $idleBytes = [int64]($bytes * ($windowSeconds / [math]::Max($totalSeconds, 0.001)))
    return [pscustomobject]@{
        Packets            = 0
        DuplicateSnapshots = 0
        BytesTotal         = $idleBytes
        BytesTcp           = [int64]0
        BytesUdp           = [int64]0
        BytesOther         = $idleBytes
        MotionBytes        = [int64]0
        WindowSeconds      = $windowSeconds
        Adapter            = $adapter.Name
    }
}

function Write-ResultCsv {
    param(
        [string]$Path,
        [DateTime]$StartedUtc,
        [DateTime]$EndedUtc,
        [string]$Source,
        $Measurement
    )
    $idleKbps = 0.0
    if ($Measurement.WindowSeconds -gt 0) {
        $idleKbps = ([double]$Measurement.BytesTotal * 8.0) / 1000.0 / $Measurement.WindowSeconds
    }
    $row = @(
        $StartedUtc.ToString("o", $INVARIANT),
        $EndedUtc.ToString("o", $INVARIANT),
        "$MotionSeconds",
        "$Seconds",
        "$SettleSeconds",
        (Format-Number $Measurement.WindowSeconds "F3"),
        "$TcpPort",
        ($UdpPorts -join "|"),
        $Audio,
        $Source,
        "$($Measurement.Packets)",
        "$($Measurement.DuplicateSnapshots)",
        "$($Measurement.BytesTotal)",
        "$($Measurement.BytesTcp)",
        "$($Measurement.BytesUdp)",
        "$($Measurement.BytesOther)",
        "$($Measurement.MotionBytes)",
        (Format-Number $idleKbps "F1")
    )
    Set-Content -LiteralPath $Path -Value $CSV_HEADER -Encoding utf8
    Add-Content -LiteralPath $Path -Value ($row -join ",") -Encoding utf8
    return $idleKbps
}

function Main {
    Assert-Preconditions
    if (-not $Out) {
        $Out = Join-Path $env:TEMP "oyna-idle-traffic.csv"
    }
    $Out = [System.IO.Path]::GetFullPath($Out)
    $outDirectory = Split-Path -Parent $Out
    if ($outDirectory -and -not (Test-Path -LiteralPath $outDirectory)) {
        [void](New-Item -ItemType Directory -Path $outDirectory -Force)
    }

    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $workDirectory = Join-Path $env:TEMP "oyna-idle-$stamp"
    [void](New-Item -ItemType Directory -Path $workDirectory -Force)
    $etlPath = Join-Path $workDirectory "idle.etl"
    $pcapPath = Join-Path $workDirectory "idle.pcapng"
    $textPath = Join-Path $workDirectory "idle.txt"

    Write-Host "Oyna idle traffic"
    Write-Host ("  audio       {0}  (chosen by the viewer's hello, recorded here only)" -f $Audio)
    Write-Host ("  ports       tcp {0}, udp {1}" -f $TcpPort, ($UdpPorts -join ","))
    Write-Host ("  motion      {0} s" -f $MotionSeconds)
    Write-Host ("  still       {0} s, first {1} s discarded, window {2} s" -f $Seconds, $SettleSeconds, ($Seconds - $SettleSeconds))
    Write-Host ("  output      {0}" -f $Out)
    Write-Host ("  work        {0}" -f $workDirectory)
    Write-Host ""

    $startedUtc = [DateTime]::UtcNow
    $source = "pktmon"
    $measurement = $null
    $pktmon = Get-Command pktmon -ErrorAction SilentlyContinue

    if ($PerfCounters) {
        Write-Warning "using adapter counters because -PerfCounters was passed; the number includes all traffic on the adapter"
        $source = "adapter-counters"
        $measurement = Measure-AdapterBytes -Motion $MotionSeconds -Settle $SettleSeconds -Total $Seconds
    }
    elseif ($null -eq $pktmon) {
        Write-Warning "pktmon is not available on this machine; falling back to adapter counters, which include every flow on the adapter and are an upper bound for the session"
        $source = "adapter-counters"
        $measurement = Measure-AdapterBytes -Motion $MotionSeconds -Settle $SettleSeconds -Total $Seconds
    }
    else {
        Set-PktmonFilters
        try {
            $packets = Measure-PktmonBytes -EtlPath $etlPath -PcapPath $pcapPath -TextPath $textPath
            $measurement = Get-PktmonWindow -Packets $packets -Motion $MotionSeconds -Settle $SettleSeconds -Total $Seconds
            if ($measurement.BytesTotal -eq 0) {
                Write-Warning "pktmon saw packets but none inside the measured window on the session ports; check the port arguments and that the viewer stayed connected"
            }
        }
        catch {
            if ($_.Exception -is [System.InvalidOperationException]) {
                # The capture worked and the session was silent on the configured
                # ports; falling back would measure every flow on the adapter and
                # call it the session's idle cost.
                throw
            }
            Write-Warning $_.Exception.Message
            Write-Warning "falling back to adapter counters; the idle number will include traffic that is not part of the session"
            $source = "adapter-counters"
            $measurement = Measure-AdapterBytes -Motion $MotionSeconds -Settle $SettleSeconds -Total $Seconds
        }
        finally {
            # Harmless when the capture already stopped; it is the only way to
            # leave no filter driver capturing after an early exit.
            [void](Invoke-Pktmon @("stop"))
            Reset-PktmonFilters
        }
    }

    $endedUtc = [DateTime]::UtcNow
    $idleKbps = Write-ResultCsv -Path $Out -StartedUtc $startedUtc -EndedUtc $endedUtc -Source $source -Measurement $measurement

    $motionKbps = 0.0
    if ($MotionSeconds -gt 0) {
        $motionKbps = ([double]$measurement.MotionBytes * 8.0) / 1000.0 / $MotionSeconds
    }

    Write-Host ""
    Write-Host "Result"
    Write-Host ("  source            {0}" -f $source)
    if ($null -ne $measurement.PSObject.Properties["Adapter"]) {
        Write-Host ("  adapter           {0}" -f $measurement.Adapter)
    }
    Write-Host ("  window            {0} s" -f (Format-Number $measurement.WindowSeconds "F1"))
    Write-Host ("  packets           {0}" -f $measurement.Packets)
    Write-Host ("  duplicate snaps   {0}" -f $measurement.DuplicateSnapshots)
    Write-Host ("  bytes total       {0}" -f $measurement.BytesTotal)
    Write-Host ("  bytes tcp         {0}" -f $measurement.BytesTcp)
    Write-Host ("  bytes udp         {0}" -f $measurement.BytesUdp)
    if ($measurement.BytesOther -gt 0) {
        Write-Host ("  bytes unattributed {0}" -f $measurement.BytesOther)
    }
    Write-Host ("  motion bytes      {0} ({1} kbps over {2} s)" -f $measurement.MotionBytes, (Format-Number $motionKbps "F1"), $MotionSeconds)
    Write-Host ("  csv               {0}" -f $Out)
    if ($source -ne "pktmon") {
        Write-Host "  note              adapter counters: upper bound, not the session's own bytes"
    }
    Write-Host ""
    # Machine-readable last line; the verification record copies it verbatim.
    Write-Host ("idle_kbps={0}" -f (Format-Number $idleKbps "F1"))

    if ($KeepEtl) {
        Write-Host ("etl kept at {0}" -f $etlPath)
    }
    else {
        try {
            Remove-Item -LiteralPath $workDirectory -Recurse -Force
        }
        catch {
            Write-Warning ("could not remove {0}: {1}" -f $workDirectory, $_.Exception.Message)
        }
    }
}

Main
