# Moving-window desktop motion generator for OrchardStream tests.
#
# DXGI Desktop Duplication only emits a frame when the desktop changes. Moving
# a topmost window forces both a duplication update and a large luma change, so
# capture -> encode -> transport -> client can be exercised without a human.

param(
    [int]$Seconds = 0
)

$targetSeconds = $Seconds

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$form = New-Object System.Windows.Forms.Form
$form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
$form.TopMost = $true
$form.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
$form.Size = New-Object System.Drawing.Size(560, 360)
$form.BackColor = [System.Drawing.Color]::FromArgb(255, 0, 170)
$form.ShowInTaskbar = $false

$label = New-Object System.Windows.Forms.Label
$label.Dock = [System.Windows.Forms.DockStyle]::Fill
$label.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
$label.Font = New-Object System.Drawing.Font("Consolas", 48, [System.Drawing.FontStyle]::Bold)
$label.ForeColor = [System.Drawing.Color]::White
$label.BackColor = [System.Drawing.Color]::Transparent
$form.Controls.Add($label)

$script:frame = 0
$watch = [System.Diagnostics.Stopwatch]::StartNew()
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 8
$timer.Add_Tick({
    $script:frame += 1
    $t = $script:frame * 0.04
    $cx = ($bounds.Width - $form.Width) / 2
    $cy = ($bounds.Height - $form.Height) / 2
    $x = [int]($cx + [Math]::Cos($t) * ($bounds.Width / 3))
    $y = [int]($cy + [Math]::Sin($t * 1.3) * ($bounds.Height / 3))
    $form.Location = New-Object System.Drawing.Point($x, $y)
    $hue = ($script:frame * 4) % 255
    $form.BackColor = [System.Drawing.Color]::FromArgb(255, $hue, (255 - $hue))
    $elapsed = $watch.Elapsed.TotalSeconds
    $label.Text = "{0:0.0} Hz" -f ($script:frame / [Math]::Max(0.001, $elapsed))
    if ($targetSeconds -gt 0 -and $elapsed -ge $targetSeconds) {
        $timer.Stop()
        $form.Close()
    }
})
$timer.Start()
$form.ShowDialog() | Out-Null
