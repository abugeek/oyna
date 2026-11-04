Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$p = Get-Process Oyna.WinUI -ErrorAction SilentlyContinue
if ($null -eq $p) { exit }

$root = [System.Windows.Automation.AutomationElement]::RootElement
$pidCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, $p.Id)
$windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCond)

$signature = @'
[DllImport("user32.dll",CharSet=CharSet.Auto, CallingConvention=CallingConvention.StdCall)]
public static extern void mouse_event(long dwFlags, long dx, long dy, long cButtons, long dwExtraInfo);
'@
$type = Add-Type -memberDefinition $signature -name "Win32MouseEventSwipe" -namespace Win32FunctionsSwipe -passThru

foreach ($w in $windows) {
    if ($w.Current.Name.StartsWith("Oyna -")) {
        $rect = $w.Current.BoundingRectangle
        $startX = [int]($rect.X + $rect.Width * 0.8)
        $endX = [int]($rect.X + $rect.Width * 0.2)
        $y = [int]($rect.Y + $rect.Height / 2)
        
        [System.Windows.Forms.Cursor]::Position = New-Object System.Drawing.Point($startX, $y)
        Start-Sleep -Milliseconds 100
        $type::mouse_event(0x02, 0, 0, 0, 0) # Down
        for ($i = 0; $i -le 10; $i++) {
            $curX = [int]($startX + ($endX - $startX) * ($i / 10.0))
            [System.Windows.Forms.Cursor]::Position = New-Object System.Drawing.Point($curX, $y)
            Start-Sleep -Milliseconds 25
        }
        $type::mouse_event(0x04, 0, 0, 0, 0) # Up
        Write-Host "Swipe sent!"
    }
}
