# Full-screen white/black flash pattern for external-camera latency tests.
#
# Run this on the captured (host) desktop, open the viewer on a second screen
# or device, and film both screens with a 120/240 fps phone. The offset between
# the host flash and the viewer flash is the glass-to-glass latency, including
# display scanout. Esc closes the pattern.
#
#   .\scripts\latency-flash.ps1 -IntervalMs 500
param(
    [int]$IntervalMs = 500
)

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$form = New-Object System.Windows.Forms.Form
$form.Text = "OrchardPane latency flash"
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
$label.Text = "HOST FLASH"
$form.Controls.Add($label)

$script:white = $true
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = [Math]::Max(50, $IntervalMs)
$timer.Add_Tick({
    $script:white = -not $script:white
    if ($script:white) {
        $form.BackColor = [System.Drawing.Color]::White
        $label.ForeColor = [System.Drawing.Color]::Black
    } else {
        $form.BackColor = [System.Drawing.Color]::Black
        $label.ForeColor = [System.Drawing.Color]::White
    }
    [Console]::WriteLine("{0:o} flash={1}" -f [DateTime]::UtcNow, [int]$script:white)
})

$form.Add_KeyDown({
    param($sender, $event)
    if ($event.KeyCode -eq [System.Windows.Forms.Keys]::Escape) {
        $sender.Close()
    }
})
$form.Add_Shown({
    $timer.Start()
    [Console]::WriteLine("latency flash running at ${IntervalMs} ms; press Esc in the window to stop")
})
$form.Add_FormClosed({ $timer.Stop() })

[System.Windows.Forms.Application]::Run($form)
