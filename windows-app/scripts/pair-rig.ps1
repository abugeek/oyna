param(
    [string]$TargetAddress = $(if ($env:OYNA_MAC_HOST) { "$($env:OYNA_MAC_HOST):5903" } else { throw 'Pass -TargetAddress or set OYNA_MAC_HOST (see scripts/RIG.md).' })
)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class OynaRigWin {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
}
"@

$rootDir = 'D:\projects\rust\oyna'
$logPath = Join-Path $rootDir 'winui-pair.txt'
$shot = Join-Path $rootDir 'winui-pair.png'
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

function Read-Text($parent, [string]$id) {
    $element = Find-ById $parent $id
    if ($null -eq $element) { return '' }
    return $element.Current.Name
}

try {
    $process = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
    $main = Find-Window $process.Id 'Oyna'
    if ($null -eq $main) { Write-Log 'main window not found'; exit 1 }
    Write-Log "main window: $($main.Current.Name)"

    # Close a pairing sheet left over from an earlier run (its Close button).
    $stale = Find-ById $main 'CloseButton'
    if ($null -ne $stale -and $stale.Current.IsEnabled) {
        $stale.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        Start-Sleep -Milliseconds 400
    }

    Open-Advanced $main
    $address = Find-ById $main 'HostBox'
    if ($null -eq $address) { Write-Log 'HostBox missing'; exit 1 }
    $value = $address.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue('')
    Start-Sleep -Milliseconds 150
    $value.SetValue($TargetAddress)
    Start-Sleep -Milliseconds 300
    Write-Log "address=$($value.Current.Value)"

    $pair = Find-ById $main 'PairButton'
    if ($null -eq $pair) { Write-Log 'PairButton missing'; exit 1 }
    $pair.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Write-Log 'pair invoked'

    # The pairing sheet is a ContentDialog inside the main window; its
    # "Yes, They Match" button is the dialog's PrimaryButton.
    $pairing = $main
    $accept = $null
    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        Start-Sleep -Milliseconds 300
        $accept = Find-ById $pairing 'PrimaryButton'
        if ($null -ne $accept) { break }
    }
    if ($null -eq $accept) { Write-Log 'pairing sheet not found'; exit 1 }
    Write-Log 'pairing sheet open'
    for ($attempt = 0; $attempt -lt 60; $attempt++) {
        if ($accept.Current.IsEnabled) { break }
        Start-Sleep -Milliseconds 250
    }
    Write-Log "digits=$(Read-Text $pairing 'DigitsText') peer=$(Read-Text $pairing 'PeerText') enabled=$($accept.Current.IsEnabled)"
    if (-not $accept.Current.IsEnabled) {
        Write-Log 'accept never enabled'
        exit 1
    }

    $rect = New-Object OynaRigWin+RECT
    [OynaRigWin]::GetWindowRect($pairing.Current.NativeWindowHandle, [ref]$rect) | Out-Null
    $width = [Math]::Max(1, $rect.Right - $rect.Left)
    $height = [Math]::Max(1, $rect.Bottom - $rect.Top)
    $bitmap = New-Object System.Drawing.Bitmap $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size $width, $height))
    $bitmap.Save($shot, [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose(); $bitmap.Dispose()
    Write-Log "pairing screenshot ${width}x${height}"

    $accept.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Write-Log 'accept invoked'

    for ($attempt = 0; $attempt -lt 40; $attempt++) {
        Start-Sleep -Milliseconds 300
        $status = Read-Text $pairing 'StatusText'
        if ($status.Length -gt 0 -and $status -notlike '*Waiting*') { break }
    }
    Write-Log "status=$status"

    $close = Find-ById $pairing 'CloseButton'
    if ($null -ne $close -and $close.Current.IsEnabled) {
        $close.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        Write-Log 'close invoked'
    }
} catch {
    Write-Log "error: $_"
    Write-Log $_.ScriptStackTrace
}
