# Full-screen white/black flash (and optional click) for external-camera tests.
#
# Run this on the captured (host) desktop, open the viewer on a second screen
# or device, and film both screens with a 120/240 fps phone. Then analyze the
# recording with scripts/measure-latency.py:
#
#   .\scripts\latency-flash.ps1 -IntervalMs 500 -Beep
#   python scripts/measure-latency.py capture.mp4 --fps 240
#
# The CSV written by -LogPath is a convenience for correlating events; the
# camera measurement does not depend on the host clock. Esc closes the pattern.
param(
    [int]$IntervalMs = 500,
    [switch]$Beep,
    [string]$LogPath = ""
)

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

if (-not $LogPath) {
    $LogPath = Join-Path $env:TEMP "oyna-latency-flash.csv"
}

# Build a short, faded 1 kHz click in memory. It is only used as an onset
# marker for the A/V analysis; the analyzer measures the recorded sound, not
# the scheduled play time.
$clickStream = New-Object System.IO.MemoryStream
$sampleRate = 48000
$durationSeconds = 0.035
$sampleCount = [int]($sampleRate * $durationSeconds)
$dataBytes = $sampleCount * 2
$writer = New-Object System.IO.BinaryWriter($clickStream)
$writer.Write([Text.Encoding]::ASCII.GetBytes("RIFF"))
$writer.Write([int](36 + $dataBytes))
$writer.Write([Text.Encoding]::ASCII.GetBytes("WAVEfmt "))
$writer.Write([int]16)
$writer.Write([int16]1)
$writer.Write([int16]1)
$writer.Write([int]$sampleRate)
$writer.Write([int]($sampleRate * 2))
$writer.Write([int16]2)
$writer.Write([int16]16)
$writer.Write([Text.Encoding]::ASCII.GetBytes("data"))
$writer.Write([int]$dataBytes)
for ($i = 0; $i -lt $sampleCount; $i++) {
    $fade = [Math]::Min(1.0, [Math]::Min($i / 96.0, ($sampleCount - $i) / 96.0))
    $value = [int16]([Math]::Sin(2 * [Math]::PI * 1000 * $i / $sampleRate) * 26000 * $fade)
    $writer.Write($value)
}
$writer.Flush()
$clickStream.Position = 0
$sound = New-Object System.Media.SoundPlayer($clickStream)
$sound.Load()

$form = New-Object System.Windows.Forms.Form
$form.Text = "Oyna latency flash"
$form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
$form.WindowState = [System.Windows.Forms.FormWindowState]::Maximized
$form.TopMost = $true
$form.KeyPreview = $true
$form.BackColor = [System.Drawing.Color]::White

$label = New-Object System.Windows.Forms.Label
$label.Dock = [System.Windows.Forms.DockStyle]::Fill
$label.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
$label.Font = New-Object System.Drawing.Font("Segoe UI", 96, [System.Drawing.FontStyle]::Bold)
$label.ForeColor = [System.Drawing.Color]::Black
$label.Text = "HOST FLASH`n#0"
$form.Controls.Add($label)

"timestamp_utc,sequence,white" | Set-Content -Path $LogPath -Encoding utf8
$script:white = $true
$script:sequence = 0

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = [Math]::Max(50, $IntervalMs)
$timer.Add_Tick({
    $script:sequence += 1
    $script:white = -not $script:white
    if ($script:white) {
        $form.BackColor = [System.Drawing.Color]::White
        $label.ForeColor = [System.Drawing.Color]::Black
    } else {
        $form.BackColor = [System.Drawing.Color]::Black
        $label.ForeColor = [System.Drawing.Color]::White
    }
    $label.Text = "{0}`n#{1}" -f ($(if ($script:white) { "HOST FLASH" } else { "HOST DARK" })), $script:sequence
    $now = [DateTime]::UtcNow
    "{0:o},{1},{2}" -f $now, $script:sequence, [int]$script:white | Add-Content -Path $LogPath -Encoding utf8
    if ($Beep -and $script:white) {
        $sound.Play()
    }
})

$form.Add_KeyDown({
    param($sender, $event)
    if ($event.KeyCode -eq [System.Windows.Forms.Keys]::Escape) {
        $sender.Close()
    }
})
$form.Add_Shown({
    $timer.Start()
    [Console]::WriteLine("latency flash running at ${IntervalMs} ms; log=$LogPath; press Esc to stop")
})
$form.Add_FormClosed({
    $timer.Stop()
    $writer.Dispose()
    $clickStream.Dispose()
})

[System.Windows.Forms.Application]::Run($form)
