$ErrorActionPreference = 'Stop'
$log = 'C:\Windows\Temp\oyna-share.log'
function Write-Log([string]$text) {
    $msg = "{0:HH:mm:ss} {1}" -f (Get-Date), $text
    Write-Host $msg
    Add-Content -Path $log -Value $msg
}
Set-Content -Path $log -Value (("{0:HH:mm:ss} start" -f (Get-Date)))

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

Get-Process Oyna.WinUI -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 2
$exe = Join-Path $env:LOCALAPPDATA 'Oyna\current\Oyna.WinUI.exe'
Start-Process -FilePath $exe
Start-Sleep -Seconds 4

$process = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
Write-Log ("process {0}" -f $process.Id)

$root = [System.Windows.Automation.AutomationElement]::RootElement
$pidCondition = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)

$window = $null
$deadline = (Get-Date).AddSeconds(20)
while ($null -eq $window -and (Get-Date) -lt $deadline) {
    $window = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $pidCondition)
    if ($null -eq $window) { Start-Sleep -Milliseconds 500 }
}
if ($null -eq $window) {
    Write-Log 'window not found'
    exit 1
}
Write-Log ("window '{0}'" -f $window.Current.Name)

# The share switch lives on the This PC page since the three-place layout.
$thisPcNav = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'ThisPcNav')))
if ($null -ne $thisPcNav) {
    $thisPcNav.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Write-Log 'Opened This PC'
    Start-Sleep -Milliseconds 500
} else {
    Write-Log 'This PC navigation item not found'
}

# Now look for ShareToggle
$idCondition = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'ShareToggle')
$toggle = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $idCondition)
if ($null -eq $toggle) {
    $nameCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'Share this PC')
    $toggle = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $nameCondition)
}

if ($null -eq $toggle) {
    Write-Log 'share toggle not found even after expand'
    # List all descendants to debug
    $all = $window.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($el in $all) {
        Write-Log ("  id={0} name='{1}' type={2}" -f $el.Current.AutomationId, $el.Current.Name, $el.Current.ControlType.ProgrammaticName)
    }
    exit 1
}

$pattern = $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
Write-Log ("toggle state {0}" -f $pattern.Current.ToggleState)
if ($pattern.Current.ToggleState -ne [System.Windows.Automation.ToggleState]::On) {
    $pattern.Toggle()
    Write-Log 'toggled on'
}

Start-Sleep -Seconds 5

$texts = $window.FindAll(
    [System.Windows.Automation.TreeScope]::Descendants,
    [System.Windows.Automation.Condition]::TrueCondition)
foreach ($element in $texts) {
    if ($element.Current.ControlType -eq [System.Windows.Automation.ControlType]::Text) {
        $value = $element.Current.Name
        if ($value -and ($value -match 'Sharing|share|device|Off|On\.|Turning|asks')) {
            Write-Log ("status text: {0}" -f $value)
        }
    }
}
Write-Log 'done'
