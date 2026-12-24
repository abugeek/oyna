#Requires -Version 7
<#
.SYNOPSIS
  Opens the built app on this desktop, walks through it and takes pictures.

.DESCRIPTION
  Uses data folders of its own, so an installed Oyna and its pairings stay as
  they are. Fails when the app closes by itself or a page does not appear.

.EXAMPLE
  pwsh -File windows-app\scripts\try-app.ps1 -App windows-app\artifacts\publish\Oyna.exe -Out try-app
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$App,
    [Parameter(Mandatory)][string]$Out
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing

$App = (Resolve-Path -LiteralPath $App).Path
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path
$script:shots = 0

function Save-Screen([string]$name) {
    $script:shots++
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bitmap = [System.Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $bitmap.Save((Join-Path $Out ('{0:00}-{1}.png' -f $script:shots, $name)))
    $graphics.Dispose()
    $bitmap.Dispose()
}

function Start-Oyna([string]$name, [int]$port) {
    $data = Join-Path $Out "data-$name"
    $process = Start-Process -FilePath $App -PassThru -ArgumentList @(
        '--instance', $name, '--port', $port, '--data-dir', "`"$data`"", '--allow-localhost')
    Write-Host "started $name as $($process.Id)"
    return $process
}

function Find-Element($process, [string]$id, [int]$seconds = 15) {
    $byProcess = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)
    $byId = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
    do {
        if ($process.HasExited) { throw "the app closed by itself (exit code $($process.ExitCode))" }
        $windows = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
            [System.Windows.Automation.TreeScope]::Children, $byProcess)
        foreach ($window in $windows) {
            $found = $window.FindFirst([System.Windows.Automation.TreeScope]::Subtree, $byId)
            if ($found) { return $found }
        }
        Start-Sleep -Milliseconds 300
    } while ([DateTime]::UtcNow -lt $deadline)
    return $null
}

function Get-Element($process, [string]$id, [int]$seconds = 15) {
    $found = Find-Element $process $id $seconds
    if (-not $found) {
        Save-Screen "missing-$id"
        throw "'$id' did not appear"
    }
    return $found
}

function Invoke-Button($process, [string]$id, [int]$seconds = 15) {
    (Get-Element $process $id $seconds).GetCurrentPattern(
        [System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700
}

function Select-Place($process, [string]$id) {
    (Get-Element $process $id).GetCurrentPattern(
        [System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 900
}

function Complete-Welcome($process, [string]$name) {
    Get-Element $process 'OnboardingNextButton' 40 | Out-Null
    Start-Sleep -Seconds 1
    Save-Screen "$name-welcome"
    # Welcome, name, network; the last step has its own button.
    foreach ($step in 'name', 'network', 'first-device') {
        Invoke-Button $process 'OnboardingNextButton'
        Save-Screen "$name-welcome-$step"
    }
    Invoke-Button $process 'OnboardingFindNearbyButton'
    Get-Element $process 'DevicesNav' 30 | Out-Null
}

$processes = @()
try {
    $one = Start-Oyna 'one' 5913
    $processes += $one
    Complete-Welcome $one 'one'
    Start-Sleep -Seconds 2
    Save-Screen 'one-devices'
    Select-Place $one 'ThisPcNav'
    Save-Screen 'one-this-pc'
    Select-Place $one 'SettingsNav'
    Save-Screen 'one-settings'
    Select-Place $one 'DevicesNav'
    Write-Host 'every page opened'
} finally {
    foreach ($process in $processes) {
        if (-not $process.HasExited) { $process.Kill() }
    }
}
