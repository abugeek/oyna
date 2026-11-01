param(
    [Parameter(Mandatory = $true)]
    [string]$TitleLike
)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$process = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
$desktop = [System.Windows.Automation.AutomationElement]::RootElement
$condition = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)
$windows = $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $condition)
foreach ($window in $windows) {
    if ($window.Current.Name -like $TitleLike) {
        [void]$window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
        Write-Output "closed $($window.Current.Name)"
    }
}
