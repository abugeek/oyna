#Requires -Version 7
<#
.SYNOPSIS
  Opens the built app twice on this desktop, as two PCs, and tries it.

.DESCRIPTION
  Walks through the welcome and every page, adds one copy to the other, swipes
  its card, sends files with Drop, shows a screen, and takes pictures on the
  way. The copies have data folders of their own, so an installed Oyna and its
  pairings stay as they are; the files that are sent do land in Downloads\Oyna.
  Fails when the app closes by itself or something does not appear.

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

# A finger and a touchpad for this desktop: Windows takes both from a program.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Threading;

public static class Hand
{
    [StructLayout(LayoutKind.Sequential)]
    private struct Spot { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct Area { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct Touch
    {
        public uint PointerType, PointerId, FrameId, PointerFlags;
        public IntPtr SourceDevice, Target;
        public Spot Pixel, Himetric, PixelRaw, HimetricRaw;
        public uint Time, HistoryCount;
        public int InputData;
        public uint KeyStates;
        public ulong PerformanceCount;
        public int ButtonChange;
        public int Padding;
        public uint TouchFlags, TouchMask;
        public Area Contact, ContactRaw;
        public uint Orientation, Pressure;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool InitializeTouchInjection(uint count, uint mode);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool InjectTouchInput(uint count, [In] Touch[] contacts);

    [DllImport("user32.dll")]
    private static extern void mouse_event(uint flags, uint x, uint y, int data, UIntPtr extra);

    private const uint Down = 0x10006, Move = 0x20006, Up = 0x40000;

    private static void Send(int x, int y, uint flags)
    {
        var touch = new Touch
        {
            PointerType = 2, PointerFlags = flags, TouchMask = 7, Orientation = 90, Pressure = 512,
            Pixel = new Spot { X = x, Y = y },
            Contact = new Area { Left = x - 2, Top = y - 2, Right = x + 2, Bottom = y + 2 },
        };
        if (!InjectTouchInput(1, new[] { touch })) { throw new Win32Exception(); }
        Thread.Sleep(12);
    }

    public static void Swipe(int x, int y, int by)
    {
        if (!InitializeTouchInjection(1, 1)) { throw new Win32Exception(); }
        Send(x, y, Down);
        for (var step = 1; by != 0 && step <= 24; step++) { Send(x + by * step / 24, y, Move); }
        // Held still at the end, so it is a slide and not a throw.
        for (var step = 0; by != 0 && step < 6; step++) { Send(x + by, y, Move); }
        Send(x + by, y, Up);
    }

    /// Two fingers sideways on a touchpad, as Windows hands them to an app.
    public static void Scroll(int by)
    {
        for (var step = 0; step < 12; step++) { mouse_event(0x1000, 0, 0, by / 12, UIntPtr.Zero); Thread.Sleep(15); }
    }
}
'@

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

# What the app shows now, as text: the pictures are for people.
function Write-Shown($process, [string]$name) {
    Write-Host "--- $name shows:"
    $byProcess = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)
    foreach ($element in [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
            [System.Windows.Automation.TreeScope]::Children, $byProcess)) {
        foreach ($part in $element.FindAll([System.Windows.Automation.TreeScope]::Subtree,
                [System.Windows.Automation.Automation]::ControlViewCondition)) {
            $now = $part.Current
            if ($now.Name -or $now.AutomationId) {
                $state = if ($now.IsEnabled) { '' } else { ' (off)' }
                Write-Host ('  {0} [{1}] {2}{3}' -f $now.ControlType.ProgrammaticName.Replace('ControlType.', ''),
                    $now.AutomationId, $now.Name, $state)
            }
        }
    }
}

function Find-Named($process, [string]$name, [int]$seconds = 10) {
    $condition = [System.Windows.Automation.AndCondition]::new(
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id),
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::NameProperty, $name))
    $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
    do {
        $found = [System.Windows.Automation.AutomationElement]::RootElement.FindFirst(
            [System.Windows.Automation.TreeScope]::Descendants, $condition)
        if ($found) { return $found }
        Start-Sleep -Milliseconds 300
    } while ([DateTime]::UtcNow -lt $deadline)
    Save-Screen 'missing-name'
    throw "'$name' did not appear"
}

function Invoke-Element($element) {
    $element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700
}

function Find-Card($process, [string]$grid, [int]$seconds) {
    $isItem = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::ListItem)
    $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
    do {
        $list = Find-Element $process $grid 1
        $card = if ($list) { $list.FindFirst([System.Windows.Automation.TreeScope]::Children, $isItem) }
        if ($card) { return $card }
        Start-Sleep -Milliseconds 300
    } while ([DateTime]::UtcNow -lt $deadline)
    return $null
}

# The menu behind the three dots of the only card.
function Invoke-CardMenu($process, [string]$item) {
    $card = Find-Card $process 'YoursGrid' 10
    if (-not $card) { throw 'the card is gone' }
    $isButton = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Button)
    Invoke-Element ($card.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $isButton))
    Save-Screen 'card-menu'
    Invoke-Element (Find-Named $process $item)
}

# Types into the system's own window for choosing files.
function Wait-Gone($process, [string]$id) {
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while (Find-Element $process $id 0) {
        if ([DateTime]::UtcNow -gt $deadline) { throw "'$id' did not go away" }
        Start-Sleep -Milliseconds 200
    }
}

function Swipe-Card($process) {
    $card = Find-Card $process 'YoursGrid' 10
    $card.SetFocus()
    Start-Sleep -Milliseconds 500
    # The list may have been redrawn meanwhile, which leaves the old card without a place.
    $card = Find-Card $process 'YoursGrid' 10
    if (-not $card) { throw 'the card is gone' }
    $at = $card.Current.BoundingRectangle
    $x, $y = [int]($at.X + $at.Width / 2), [int]($at.Y + $at.Height / 2)
    [Hand]::Swipe($x, $y, 170)
    Get-Element $process 'SwipeSendFiles' 5 | Out-Null
    Get-Element $process 'SwipeShowScreen' 1 | Out-Null
    Start-Sleep -Milliseconds 500
    Save-Screen 'swiped-right'
    [Hand]::Swipe($x, $y, -170)
    Wait-Gone $process 'SwipeSendFiles'
    [Hand]::Swipe($x, $y, -170)
    Get-Element $process 'SwipeRename' 5 | Out-Null
    Get-Element $process 'SwipeRemove' 1 | Out-Null
    Start-Sleep -Milliseconds 500
    Save-Screen 'swiped-left'
    # A tap on what still shows of the card closes it, and does nothing else.
    [Hand]::Swipe([int]$at.X + 16, $y, 0)
    Wait-Gone $process 'SwipeRename'
    foreach ($id in 'PrimaryButton', 'VideoPanel') {
        if (Find-Element $process $id 1) { throw 'the tap opened something' }
    }
    Write-Host 'a finger swipes the card both ways'

    $away = [System.Windows.Forms.Cursor]::Position
    [System.Windows.Forms.Cursor]::Position = [System.Drawing.Point]::new($x, $y)
    Start-Sleep -Milliseconds 400
    # The wheel turns to the left when the fingers push the card to the right.
    [Hand]::Scroll(-240)
    Get-Element $process 'SwipeSendFiles' 5 | Out-Null
    # A long one back closes it, and does not go on to Remove.
    [Hand]::Scroll(360)
    Wait-Gone $process 'SwipeSendFiles'
    Start-Sleep -Milliseconds 600
    if (Find-Element $process 'SwipeRemove' 1) { throw 'closing the card opened the other side' }
    [System.Windows.Forms.Cursor]::Position = $away
    Start-Sleep -Milliseconds 600
    Write-Host 'two fingers on a touchpad do too'
}

function Select-Files([string[]]$paths) {
    Start-Sleep -Seconds 3
    Save-Screen 'choose-files'
    $names = ($paths | ForEach-Object { "`"$_`"" }) -join ' '
    [System.Windows.Forms.SendKeys]::SendWait(($names -replace '([+^%~(){}\[\]])', '{$1}'))
    Start-Sleep -Milliseconds 500
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
}

function Wait-Text($process, [string]$id, [string]$like, [int]$seconds) {
    $deadline = [DateTime]::UtcNow.AddSeconds($seconds)
    $last = ''
    do {
        $element = Find-Element $process $id 1
        $now = if ($element) { $element.Current.Name } else { '' }
        if ($now -ne $last) { Write-Host "  $id says: $now"; $last = $now }
        if ($now -like $like) { return }
        Start-Sleep -Milliseconds 150
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "'$id' never said '$like'; the last was '$last'"
}

# One adds the other. Both people compare the code and say it is their own.
function Add-Device($one, $two) {
    Select-Place $two 'ThisPcNav'
    (Get-Element $two 'ShareToggle').GetCurrentPattern(
        [System.Windows.Automation.TogglePattern]::Pattern).Toggle()
    Start-Sleep -Seconds 3
    Select-Place $two 'DevicesNav'
    Invoke-Button $two 'AddDeviceButton'
    Save-Screen 'two-add-device'
    $card = Find-Card $one 'NearbyGrid' 40
    if (-not $card) { throw 'the other copy was not found nearby' }
    Write-Host "found nearby: $($card.Current.Name)"
    Invoke-Element $card
    Start-Sleep -Seconds 2
    Save-Screen 'pairing'
    foreach ($try in 1..12) {
        if ((Find-Card $one 'YoursGrid' 1) -and (Find-Card $two 'YoursGrid' 1)) { break }
        foreach ($side in $one, $two) {
            $yes = Find-Element $side 'PrimaryButton' 1
            if ($yes -and $yes.Current.IsEnabled) {
                Write-Host "  pressing: $($yes.Current.Name)"
                Invoke-Element $yes
            }
        }
    }
    foreach ($side in $one, $two) {
        $card = Find-Card $side 'YoursGrid' 15
        if (-not $card) { throw 'the added device has no card' }
        Write-Host "My Devices has: $($card.Current.Name)"
    }
    Save-Screen 'added'
}

function Send-Files($one, $two) {
    $folder = Join-Path $Out 'to-send'
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
    $stamp = [DateTime]::UtcNow.ToString('HHmmss')
    $photo = Join-Path $folder "Photo-$stamp.png"
    $bitmap = [System.Drawing.Bitmap]::new(900, 1200)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.Clear([System.Drawing.Color]::OrangeRed)
    $graphics.FillEllipse([System.Drawing.Brushes]::Gold, 200, 300, 500, 500)
    $graphics.Dispose()
    $bitmap.Save($photo)
    $bitmap.Dispose()
    $notes = Join-Path $folder "Notes-$stamp.txt"
    Set-Content -LiteralPath $notes -Value 'Salom'

    Invoke-CardMenu $one 'Send files…'
    Select-Files $photo, $notes
    Wait-Text $one 'DropTitle' 'Push it up to send' 30
    Start-Sleep -Milliseconds 800
    Save-Screen 'drop-together'
    Write-Shown $one 'one'
    Invoke-Button $one 'DropSend'
    Save-Screen 'drop-flying'
    Wait-Text $two 'DropTitle' 'Saved to Downloads' 20
    Save-Screen 'drop-saved'
    foreach ($file in $photo, $notes) {
        $there = Join-Path $HOME "Downloads\Oyna\$(Split-Path -Leaf $file)"
        if ((Get-FileHash -LiteralPath $there).Hash -ne (Get-FileHash -LiteralPath $file).Hash) {
            throw "$there is not the file that was sent"
        }
        Remove-Item -LiteralPath $there
    }
    Write-Host 'both files arrived whole'
    Start-Sleep -Seconds 4
}

function Show-Screen($one, $two) {
    Invoke-CardMenu $one 'Show my screen here'
    Wait-Text $two 'DropTitle' '*wants to show you its screen' 30
    Save-Screen 'show-asks'
    Invoke-Button $two 'DropAccept'
    Get-Element $two 'DisconnectButton' 30 | Out-Null
    Start-Sleep -Seconds 6
    Save-Screen 'show-opened'
    Write-Host 'the screen opened there'
    # The bar with Disconnect hides by itself; the window's own button stays.
    $byProcess = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $two.Id)
    $session = [System.Windows.Automation.AutomationElement]::RootElement.FindAll(
        [System.Windows.Automation.TreeScope]::Children, $byProcess) |
        Where-Object { $_.Current.Name -like 'Oyna — *' } | Select-Object -First 1
    $session.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
    Wait-Gone $one 'SharingBanner'
    Write-Host 'and closed again'
}

# A pointer that rests on a card warms up a connection to it. Both copies share
# this desktop, so keep it out of the way.
$screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
[System.Windows.Forms.Cursor]::Position = [System.Drawing.Point]::new($screen.Right - 1, $screen.Bottom - 1)

$copies = [ordered]@{}
try {
    foreach ($name in 'one', 'two') {
        $copies[$name] = Start-Oyna $name (5913 + $copies.Count)
        Complete-Welcome $copies[$name] $name
        Start-Sleep -Seconds 2
        Save-Screen "$name-devices"
    }
    $one, $two = $copies['one'], $copies['two']
    Select-Place $one 'ThisPcNav'
    Save-Screen 'one-this-pc'
    Select-Place $one 'SettingsNav'
    Save-Screen 'one-settings'
    Select-Place $one 'DevicesNav'
    Write-Host 'every page opened'
    Add-Device $one $two
    Swipe-Card $one
    Send-Files $one $two
    Show-Screen $one $two
} catch {
    Save-Screen 'stopped-here'
    foreach ($name in $copies.Keys) {
        if (-not $copies[$name].HasExited) { Write-Shown $copies[$name] $name }
        $logs = Join-Path $Out "data-$name\logs"
        Get-ChildItem -LiteralPath $logs -File -ErrorAction SilentlyContinue | ForEach-Object {
            Write-Host "--- $name, $($_.Name):"
            Get-Content -LiteralPath $_.FullName | Where-Object { $_ -notmatch 'mdns_sd|receiver report|: pong ' } |
                Select-Object -Last 60 | Write-Host
        }
    }
    throw
} finally {
    foreach ($process in $copies.Values) {
        if (-not $process.HasExited) { $process.Kill() }
    }
}
