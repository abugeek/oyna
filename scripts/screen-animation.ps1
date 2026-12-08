# Continuous desktop animation for OynaStream end-to-end tests.
#
# DXGI Desktop Duplication only produces a new frame when the desktop changes.
# A headless/static test desktop therefore looks like a 0 fps host. This window
# repaints at roughly 120 Hz so capture, encode, transport, and the client
# renderer can be exercised without a human moving the mouse.

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class WinMmTimer {
    [DllImport("winmm.dll")]
    public static extern uint timeBeginPeriod(uint uPeriod);
    [DllImport("winmm.dll")]
    public static extern uint timeEndPeriod(uint uPeriod);
}
"@

$logPath = Join-Path $env:TEMP 'oyna-motion.log'
"starting" | Set-Content $logPath

$timerStarted = $false
try {
    [void][WinMmTimer]::timeBeginPeriod(1)
    $timerStarted = $true
    $form = New-Object System.Windows.Forms.Form
    $form.Text = "OynaStream Motion Generator"
    $form.WindowState = [System.Windows.Forms.FormWindowState]::Maximized
    $form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
    $form.TopMost = $true
    $form.BackColor = [System.Drawing.Color]::FromArgb(16, 20, 31)
    $form.KeyPreview = $false

    $script:frame = 0
    $script:started = [DateTime]::UtcNow
    $script:label = New-Object System.Windows.Forms.Label
    $script:label.AutoSize = $false
    $script:label.Dock = [System.Windows.Forms.DockStyle]::Fill
    $script:label.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
    $script:label.Font = New-Object System.Drawing.Font("Consolas", 96, [System.Drawing.FontStyle]::Bold)
    $script:label.ForeColor = [System.Drawing.Color]::FromArgb(51, 209, 122)
    $form.Controls.Add($script:label)

    $timer = New-Object System.Windows.Forms.Timer
    $timer.Interval = 4
    $timer.Add_Tick({
        $script:frame += 1
        $elapsed = ([DateTime]::UtcNow - $script:started).TotalSeconds
        $rate = $script:frame / [Math]::Max(0.001, $elapsed)
        $hue = [int](($script:frame * 3) % 360)
        $script:label.ForeColor = [System.Drawing.Color]::FromArgb(
            [int](128 + 127 * [Math]::Sin($script:frame * 0.05)),
            [int](128 + 127 * [Math]::Sin($script:frame * 0.05 + 2.1)),
            [int](128 + 127 * [Math]::Sin($script:frame * 0.05 + 4.2)))
        $script:label.Text = "{0:0.000}s`n{1:0.0} Hz`n{2}" -f $elapsed, $rate, $hue
    })
    $timer.Start()
    $form.Add_Shown({ "shown" | Add-Content $logPath })
    $form.ShowDialog() | Out-Null
} catch {
    $_ | Out-String | Add-Content $logPath
} finally {
    if ($timerStarted) {
        [void][WinMmTimer]::timeEndPeriod(1)
    }
}
