param(
    [ValidateSet('device', 'oneoff')]
    [string]$AuthMode = 'device',
    [string]$TargetAddress = $(if ($env:OYNA_MAC_HOST) { "$($env:OYNA_MAC_HOST):5903" } else { throw 'Pass -TargetAddress or set OYNA_MAC_HOST (see scripts/RIG.md).' }),
    [ValidateSet('Automatic', 'H.264', 'HEVC', 'AV1')]
    [string]$Codec = 'HEVC',
    [switch]$KeepExisting
)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class OynaConnectWin {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
}
"@

$rootDir = 'D:\projects\rust\oyna'
$logPath = Join-Path $rootDir 'winui-session.txt'
$shot = Join-Path $rootDir 'winui-session.png'
Remove-Item $logPath -ErrorAction SilentlyContinue
function Write-Log([string]$text) { Add-Content -Path $logPath -Value "$(Get-Date -Format o) $text" }

function Find-ById($parent, [string]$id) {
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    return $parent.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}


function Open-Advanced($parent) {
    # The address fields live in Settings -> Advanced since the three-place layout.
    $settingsNav = Find-ById $parent 'SettingsNav'
    if ($null -ne $settingsNav) {
        $settingsNav.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
        Start-Sleep -Milliseconds 400
    }
    $advanced = Find-ById $parent 'AdvancedPanel'
    if ($null -ne $advanced) {
        $expand = $advanced.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        if ($expand.Current.ExpandCollapseState -ne [System.Windows.Automation.ExpandCollapseState]::Expanded) {
            $expand.Expand()
            Start-Sleep -Milliseconds 400
        }
    }
}

function Find-Window([int]$processId, [string]$nameLike) {
    $desktop = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $processId)
    $windows = $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $condition)
    foreach ($window in $windows) {
        if ($window.Current.Name -like $nameLike) { return $window }
    }
    return $null
}

try {
    $process = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
    $main = Find-Window $process.Id 'Oyna'
    if ($null -eq $main) { Write-Log 'main window not found'; exit 1 }

    $stale = Find-Window $process.Id 'Oyna *'
    if (-not $KeepExisting -and $null -ne $stale) {
        [void]$stale.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
        Start-Sleep -Milliseconds 600
    }

    Open-Advanced $main
    $address = Find-ById $main 'HostBox'
    $value = $address.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue('')
    Start-Sleep -Milliseconds 120
    $value.SetValue($TargetAddress)
    Start-Sleep -Milliseconds 200

    $authBox = Find-ById $main 'AuthBox'
    if ($null -ne $authBox) {
        $expand = $authBox.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        $expand.Expand()
        Start-Sleep -Milliseconds 300
        $authName = if ($AuthMode -eq 'oneoff') { 'Help someone (view only)' } else { 'One of your devices' }
        $itemCondition = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::NameProperty, $authName)
        $item = $authBox.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $itemCondition)
        if ($null -ne $item) {
            $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
        }
        $expand.Collapse()
        Write-Log "$AuthMode auth selected"
    }

    $codecBox = Find-ById $main 'CodecBox'
    if ($null -ne $codecBox) {
        $expand = $codecBox.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
        $expand.Expand()
        Start-Sleep -Milliseconds 300
        $itemCondition = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::NameProperty, $Codec)
        $item = $codecBox.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $itemCondition)
        if ($null -ne $item) {
            $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
        }
        $expand.Collapse()
        Write-Log "$Codec selected"
    }

    $connect = Find-ById $main 'ConnectButton'
    if ($null -eq $connect) {
        $nameCondition = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::NameProperty, 'Open this device')
        $connect = $main.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $nameCondition)
    }
    if ($null -eq $connect) { Write-Log 'ConnectButton missing'; exit 1 }
    $connect.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Write-Log 'connect invoked'

    $session = $null
    for ($attempt = 0; $attempt -lt 50; $attempt++) {
        Start-Sleep -Milliseconds 300
        $session = Find-Window $process.Id "*$TargetAddress*"
        if ($null -ne $session) { break }
    }
    if ($null -eq $session) { Write-Log 'session window not found'; exit 1 }
    Write-Log "session window: $($session.Current.Name)"

    Start-Sleep -Seconds 8
    $metrics = Find-ById $session 'MetricsText'
    if ($null -ne $metrics) { Write-Log "metrics=$($metrics.Current.Name)" }

    $rect = New-Object OynaConnectWin+RECT
    [OynaConnectWin]::GetWindowRect($session.Current.NativeWindowHandle, [ref]$rect) | Out-Null
    $width = [Math]::Max(1, $rect.Right - $rect.Left)
    $height = [Math]::Max(1, $rect.Bottom - $rect.Top)
    [OynaConnectWin]::SetForegroundWindow($session.Current.NativeWindowHandle) | Out-Null
    Start-Sleep -Milliseconds 600
    $bitmap = New-Object System.Drawing.Bitmap $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size $width, $height))
    $bitmap.Save($shot, [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose(); $bitmap.Dispose()
    Write-Log "screenshot ${width}x${height}"
} catch {
    Write-Log "error: $_"
    Write-Log $_.ScriptStackTrace
}
