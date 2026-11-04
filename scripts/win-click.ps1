Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$p = Get-Process Oyna.WinUI -ErrorAction SilentlyContinue
if ($null -eq $p) { Write-Host "No process"; exit }

$root = [System.Windows.Automation.AutomationElement]::RootElement
$pidCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ProcessIdProperty, $p.Id)
$windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCond)

$signature = @'
[DllImport("user32.dll",CharSet=CharSet.Auto, CallingConvention=CallingConvention.StdCall)]
public static extern void mouse_event(long dwFlags, long dx, long dy, long cButtons, long dwExtraInfo);
'@
$type = Add-Type -memberDefinition $signature -name "Win32MouseEvent" -namespace Win32Functions -passThru

foreach ($w in $windows) {
    Write-Host ("Window: " + $w.Current.Name + " Rect: " + $w.Current.BoundingRectangle.ToString())
    if ($w.Current.Name.StartsWith("Oyna -")) {
        $rect = $w.Current.BoundingRectangle
        $centerX = [int]($rect.X + $rect.Width / 2)
        $centerY = [int]($rect.Y + $rect.Height / 2)
        Write-Host "Clicking at $centerX, $centerY"
        [System.Windows.Forms.Cursor]::Position = New-Object System.Drawing.Point($centerX, $centerY)
        Start-Sleep -Milliseconds 200
        $type::mouse_event(0x02, 0, 0, 0, 0)
        Start-Sleep -Milliseconds 100
        $type::mouse_event(0x04, 0, 0, 0, 0)
        Write-Host "Click sent successfully!"
    }
}
