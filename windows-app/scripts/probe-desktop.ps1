Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$root = 'D:\projects\rust\oyna'
$probe = Join-Path $root 'winui-probe.txt'
$shot = Join-Path $root 'winui-screen.png'

Get-Process |
    Where-Object { $_.MainWindowHandle -ne 0 } |
    Select-Object ProcessName, Id, MainWindowTitle |
    Format-Table -AutoSize |
    Out-File -FilePath $probe -Encoding UTF8

Add-Content -Path $probe -Value "session=$((Get-Process -Id $PID).SessionId)"

$bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bitmap.Save($shot, [System.Drawing.Imaging.ImageFormat]::Png)
$graphics.Dispose()
$bitmap.Dispose()
