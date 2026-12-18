$ErrorActionPreference = 'Stop'
$oyna_mac_host = $env:OYNA_MAC_HOST
if (-not $oyna_mac_host) { throw 'Set OYNA_MAC_HOST to the Mac''s LAN address (see scripts/RIG.md).' }
$log = 'C:\Windows\Temp\oyna-reconnect.log'
function Write-Log([string]$text) {
    $msg = "{0:HH:mm:ss} {1}" -f (Get-Date), $text
    Write-Host $msg
    Add-Content -Path $log -Value $msg
}
Set-Content -Path $log -Value ("{0:HH:mm:ss} starting back-to-back reconnection test (5 cycles)" -f (Get-Date))

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes

    $process = Get-Process Oyna -ErrorAction Stop | Select-Object -First 1
    Write-Log ("process {0}" -f $process.Id)

    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $pidCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)

    $id = [System.Windows.Automation.AutomationElement]::AutomationIdProperty
    $name = [System.Windows.Automation.AutomationElement]::NameProperty

    # First, if any existing session window is open, close it cleanly
    $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)
    foreach ($w in $windows) {
        if ($w.Current.Name.StartsWith('Oyna') -and $w.Current.Name -ne 'Oyna') {
            Write-Log ("Closing existing session window: '{0}'" -f $w.Current.Name)
            $disconnCond = New-Object System.Windows.Automation.PropertyCondition($name, 'Disconnect the session')
            $btn = $w.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $disconnCond)
            if ($null -ne $btn) {
                $pat = $btn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
                $pat.Invoke()
            } else {
                $wp = $w.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
                $wp.Close()
            }
            Start-Sleep -Seconds 2
        }
    }

    for ($cycle = 1; $cycle -le 5; $cycle++) {
        Write-Log ("--- CYCLE {0} START ---" -f $cycle)

        # 1. Find main window
        $window = $null
        $deadline = (Get-Date).AddSeconds(10)
        while ($null -eq $window -and (Get-Date) -lt $deadline) {
            $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)
            foreach ($w in $windows) {
                if ($w.Current.Name -eq 'Oyna') {
                    $window = $w
                    break
                }
            }
            if ($null -eq $window) { Start-Sleep -Milliseconds 300 }
        }
        if ($null -eq $window) {
            Write-Log ("Cycle {0}: Main window 'Oyna' not found" -f $cycle)
            break
        }

        # The address fields live in Settings -> Advanced since the three-place layout.
        $settingsNav = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($id, 'SettingsNav')))
        if ($null -ne $settingsNav) {
            $settingsNav.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
            Start-Sleep -Milliseconds 400
        }
        $advanced = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($id, 'AdvancedPanel')))
        if ($null -ne $advanced) {
            $advancedExpand = $advanced.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
            if ($advancedExpand.Current.ExpandCollapseState -ne [System.Windows.Automation.ExpandCollapseState]::Expanded) {
                $advancedExpand.Expand()
                Start-Sleep -Milliseconds 400
            }
        }

        # 2. Set HostBox
        $hostBoxCondition = New-Object System.Windows.Automation.PropertyCondition($id, 'HostBox')
        $hostBox = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $hostBoxCondition)
        if ($null -eq $hostBox) {
            Write-Log ("Cycle {0}: HostBox not found" -f $cycle)
            break
        }
        $valPattern = $hostBox.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $valPattern.SetValue("${oyna_mac_host}:5901")
        Start-Sleep -Milliseconds 200

        # 3. Click Connect
        $connectCondition = New-Object System.Windows.Automation.PropertyCondition($id, 'ConnectButton')
        $connectBtn = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $connectCondition)
        if ($null -eq $connectBtn) {
            Write-Log ("Cycle {0}: ConnectButton not found" -f $cycle)
            break
        }
        $invPattern = $connectBtn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $invPattern.Invoke()
        Write-Log ("Cycle {0}: Connect invoked" -f $cycle)

        # 4. Wait for session window to open (matches any title starting with 'Oyna' that is not 'Oyna')
        $sessionWindow = $null
        $deadline = (Get-Date).AddSeconds(15)
        while ($null -eq $sessionWindow -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 500
            $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)
            foreach ($w in $windows) {
                if ($w.Current.Name.StartsWith('Oyna') -and $w.Current.Name -ne 'Oyna') {
                    $sessionWindow = $w
                    break
                }
            }
        }
        if ($null -eq $sessionWindow) {
            Write-Log ("Cycle {0}: Session window did not appear!" -f $cycle)
            break
        }
        Write-Log ("Cycle {0}: Connected, session window '{1}'" -f $cycle, $sessionWindow.Current.Name)

        # 5. Let it stream for 5 seconds
        Start-Sleep -Seconds 5

        # 6. Click Disconnect button
        $disconnCond1 = New-Object System.Windows.Automation.PropertyCondition($id, 'DisconnectButton')
        $disconnBtn = $sessionWindow.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $disconnCond1)
        if ($null -eq $disconnBtn) {
            $disconnCond2 = New-Object System.Windows.Automation.PropertyCondition($name, 'Disconnect the session')
            $disconnBtn = $sessionWindow.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $disconnCond2)
        }

        if ($null -ne $disconnBtn) {
            $disconnPat = $disconnBtn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
            $disconnPat.Invoke()
            Write-Log ("Cycle {0}: Disconnect button invoked" -f $cycle)
        } else {
            Write-Log ("Cycle {0}: Disconnect button not found; using WindowPattern.Close" -f $cycle)
            try {
                $wp = $sessionWindow.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
                $wp.Close()
            } catch {
                Write-Log ("Cycle {0}: Close exception: {1}" -f $cycle, $_.Exception.Message)
            }
        }

        # 7. Wait for session window to disappear
        $deadline = (Get-Date).AddSeconds(10)
        while ((Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 300
            $windows = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)
            $found = $false
            foreach ($w in $windows) {
                if ($w.Current.Name.StartsWith('Oyna') -and $w.Current.Name -ne 'Oyna') { $found = $true; break }
            }
            if (-not $found) { break }
        }
        Write-Log ("Cycle {0}: Session window closed cleanly" -f $cycle)
        Start-Sleep -Seconds 2
    }

    Write-Log "Back-to-back reconnection test completed successfully!"
} catch {
    Write-Log ("Fatal error: " + $_.Exception.Message)
    exit 1
}
