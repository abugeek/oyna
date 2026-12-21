$ErrorActionPreference = 'Stop'
$oyna_android_host = $env:OYNA_ANDROID_HOST
if (-not $oyna_android_host) { throw 'Set OYNA_ANDROID_HOST to the Android phone''s LAN address (see scripts/RIG.md).' }
$log = 'C:\Windows\Temp\oyna-win-to-android.log'
function Write-Log([string]$text) {
    $msg = "{0:HH:mm:ss} {1}" -f (Get-Date), $text
    Write-Host $msg
    Add-Content -Path $log -Value $msg
}
Set-Content -Path $log -Value ("{0:HH:mm:ss} starting Windows -> Android back-to-back reconnection test" -f (Get-Date))

try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes

    $process = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
    Write-Log ("process {0}" -f $process.Id)

    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $pidCondition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)

    $id = [System.Windows.Automation.AutomationElement]::AutomationIdProperty
    $name = [System.Windows.Automation.AutomationElement]::NameProperty

    # Close any existing session window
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

    for ($cycle = 1; $cycle -le 3; $cycle++) {
        Write-Log ("--- CYCLE {0} START: Windows Viewer -> Android Host ({1}:5901) ---" -f $cycle, $oyna_android_host)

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
        $valPattern.SetValue("${oyna_android_host}:5901")
        Start-Sleep -Milliseconds 200

        # 3. Select Help someone (one-off) in AuthBox
        $authBoxCondition = New-Object System.Windows.Automation.PropertyCondition($id, 'AuthBox')
        $authBox = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $authBoxCondition)
        if ($null -ne $authBox) {
            $expandPattern = $authBox.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
            $expandPattern.Expand()
            Start-Sleep -Milliseconds 200
            $item = $authBox.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($name, 'Help someone (view only)')))
            if ($null -ne $item) {
                $selPattern = $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
                $selPattern.Select()
                Write-Log ("Cycle {0}: Selected Help someone (one-off) in AuthBox" -f $cycle)
            }
            $expandPattern.Collapse()
            Start-Sleep -Milliseconds 200
        }

        # 4. Select H.264 in CodecBox
        $codecBoxCondition = New-Object System.Windows.Automation.PropertyCondition($id, 'CodecBox')
        $codecBox = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $codecBoxCondition)
        if ($null -ne $codecBox) {
            $expandPattern = $codecBox.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
            $expandPattern.Expand()
            Start-Sleep -Milliseconds 200
            $item = $codecBox.FindFirst([System.Windows.Automation.TreeScope]::Descendants, (New-Object System.Windows.Automation.PropertyCondition($name, 'H.264')))
            if ($null -ne $item) {
                $selPattern = $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
                $selPattern.Select()
                Write-Log ("Cycle {0}: Selected H.264 in CodecBox" -f $cycle)
            }
            $expandPattern.Collapse()
            Start-Sleep -Milliseconds 200
        }

        # 5. Click Connect
        $connectCondition = New-Object System.Windows.Automation.PropertyCondition($id, 'ConnectButton')
        $connectBtn = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $connectCondition)
        if ($null -eq $connectBtn) {
            Write-Log ("Cycle {0}: ConnectButton not found" -f $cycle)
            break
        }
        $invPattern = $connectBtn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $invPattern.Invoke()
        Write-Log ("Cycle {0}: Connect invoked" -f $cycle)

        # 6. Wait for session window to open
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

        # 7. Let it stream for 5 seconds
        Start-Sleep -Seconds 5

        # 8. Click Disconnect button
        $disconnCond1 = New-Object System.Windows.Automation.PropertyCondition($id, 'DisconnectButton')
        $disconnBtn = $sessionWindow.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $disconnCond1)
        if ($null -eq $disconnBtn) {
            $disconnCond2 = New-Object System.Windows.Automation.PropertyCondition($name, 'Disconnect the session')
            $disconnBtn = $sessionWindow.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $disconnCond2)
        }
        if ($null -ne $disconnBtn) {
            $pat = $disconnBtn.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
            $pat.Invoke()
            Write-Log ("Cycle {0}: Disconnected via DisconnectButton" -f $cycle)
        } else {
            $wp = $sessionWindow.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
            $wp.Close()
            Write-Log ("Cycle {0}: Closed session window directly" -f $cycle)
        }

        Start-Sleep -Seconds 2
        Write-Log ("Cycle {0} completed successfully" -f $cycle)
    }

    Write-Log "Windows -> Android reconnection test finished."
} catch {
    Write-Log ("Error: {0}" -f $_.Exception.ToString())
}
